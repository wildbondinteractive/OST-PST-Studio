//! The long jobs, end to end: convert or repair to a new PST, export, verify.
//!
//! Each one opens its own `Mailbox` on the source (so a window browsing the same file
//! is never blocked), writes to a `.partial` beside the destination, validates, and only
//! then moves the result into place. Progress goes out as [`JobProgress`] snapshots; the
//! callback's `false` cancels at the next safe point, and a cancelled job leaves nothing
//! behind that could be mistaken for a finished file.

use crate::fsutil;
use crate::mailbox::{Mailbox, OpenOptions};
use crate::model::*;
use crate::report::{
    CheckStatus, JobReport, OutlookCompatibility, ValidationStatus, Verdict, VerdictLevel,
};
use crate::validate::{validate_output, Expected, STORE_CHECK};
use std::path::Path;
use std::time::Instant;

/// What a job calls with its progress. `false` asks it to stop.
pub type Reporter<'a> = &'a mut dyn FnMut(&JobProgress) -> bool;

/// Tracks one job's progress across phases and throttles what is reported.
struct Tracker<'a> {
    on: Reporter<'a>,
    started: Instant,
    last: Instant,
    p: JobProgress,
    cancelled: bool,
}

impl<'a> Tracker<'a> {
    fn new(on: Reporter<'a>) -> Tracker<'a> {
        Tracker {
            on,
            started: Instant::now(),
            last: Instant::now() - std::time::Duration::from_secs(1),
            p: JobProgress::default(),
            cancelled: false,
        }
    }

    fn phase(&mut self, name: &str, determinate: bool) -> bool {
        self.p.phase = name.to_string();
        self.p.done = 0;
        self.p.total = 0;
        self.p.determinate = determinate;
        self.p.eta_ms = None;
        self.emit(true)
    }

    fn emit(&mut self, force: bool) -> bool {
        if self.cancelled {
            return false;
        }
        let now = Instant::now();
        if !force && now.duration_since(self.last).as_millis() < 100 {
            return true;
        }
        self.last = now;
        self.p.elapsed_ms = self.started.elapsed().as_millis() as u64;
        if self.p.determinate
            && self.p.done > 0
            && self.p.total > self.p.done
            && self.p.elapsed_ms > 2000
        {
            let per = self.p.elapsed_ms as f64 / self.p.done as f64;
            self.p.eta_ms = Some((per * (self.p.total - self.p.done) as f64) as u64);
        }
        if !(self.on)(&self.p) {
            self.cancelled = true;
            return false;
        }
        true
    }

    /// An engine progress callback bound to this tracker for the current phase.
    fn engine(&mut self) -> impl FnMut(u64, u64) -> bool + use<'_, 'a> {
        move |done, total| {
            self.p.done = done;
            self.p.total = total;
            self.p.determinate = total > 0;
            self.emit(done >= total)
        }
    }
}

fn file_size(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn fill_source(report: &mut JobReport, mb: &Mailbox) {
    let info = mb.info();
    report.source.size_bytes = info.size_bytes;
    report.source.format = Some(info.format);
    report.source.is_ost = Some(info.is_ost);
    report.source_health = Some(info.health);
    report.index_source = Some(info.index_source);
    report.source_counts.folders = info.folder_count;
    report.source_counts.messages = info.message_count;
    report.source_counts.nodes = info.node_count;
    report.source_counts.blocks = info.block_count;
    report.corruption = info.warnings.clone();
    report.corruption_count = info.problem_count;
    if let Some(r) = &info.recovery {
        report.recovery_actions.push(format!(
            "The header's index was unusable or bypassed. Swept {} pages: {} node pages and {} block pages survived, {} failed their checksum.",
            r.pages_scanned, r.nbt_pages, r.bbt_pages, r.damaged_pages
        ));
        if r.carved_blocks > 0 {
            report.recovery_actions.push(format!(
                "Carved {} blocks out of the file with no index at all.",
                r.carved_blocks
            ));
        }
        report.recovery_actions.push(format!(
            "Recovered {} nodes from surviving index pages.",
            r.swept_nodes
        ));
        if r.superseded > 0 {
            report.recovery_actions.push(format!(
                "{} superseded index entries ignored (older copies of things that later moved); {} could not be confirmed against the bytes on disk.",
                r.superseded, r.unresolved
            ));
        }
        if !r.stale.is_empty() {
            let gone = r.stale.iter().filter(|s| s.dangling).count();
            report.recovery_actions.push(format!(
                "{} node(s) recovered at a revision that cannot be confirmed, {} of them pointing at data no longer in the file. These read normally but may be an older copy.",
                r.stale.len(),
                gone
            ));
            for s in r.stale.iter().take(20) {
                report.recovery_actions.push(if s.dangling {
                    format!(
                        "  node 0x{:X}: its data block {} is not in the file",
                        s.nid, s.bid_data
                    )
                } else {
                    format!(
                        "  node 0x{:X}: {} revisions survive, took block {} as the newest",
                        s.nid, s.versions, s.bid_data
                    )
                });
            }
        }
    }
    if !info.essentials_missing.is_empty() {
        report.warnings.push(format!(
            "The source is missing {}. A PST written from it will not open in Outlook; export is the way to get the mail out.",
            info.essentials_missing.join(" and ")
        ));
    }
}

/// Convert an OST or ANSI PST to a Unicode PST, or repair a PST to a new file. The two
/// are the same job: `repair::rebuild` copies a 512-byte-page Unicode file block for
/// block and converts anything else a level up.
pub fn run_convert(id: &str, kind: JobKind, opts: &ConvertOptions, on: Reporter) -> JobReport {
    let mut report = JobReport::new(id, kind, &opts.source, &opts.destination);
    let mut t = Tracker::new(on);
    let src = Path::new(&opts.source);
    let dst = Path::new(&opts.destination);

    macro_rules! fail {
        ($r:expr, $e:expr) => {{
            let e: String = $e;
            if crate::is_cancelled(&e) {
                $r.finish(JobStatus::Cancelled);
            } else {
                $r.errors.push(e);
                $r.finish(JobStatus::Failed);
            }
            return $r;
        }};
    }

    if !t.phase("Opening source", false) {
        fail!(report, crate::CANCELLED.into());
    }
    let mut mb = match Mailbox::open(
        src,
        OpenOptions {
            salvage: opts.salvage,
            cache_dir: None,
        },
        &mut t.engine(),
    ) {
        Ok(m) => m,
        Err(e) => fail!(report, e),
    };
    fill_source(&mut report, &mb);
    if opts.salvage {
        report.recovery_actions.insert(
            0,
            "Salvage mode: the header's index was ignored and rebuilt by sweeping.".into(),
        );
    }

    // Where the output goes, decided before any work is done.
    let target = match fsutil::resolve_output(dst, opts.collision) {
        Ok(p) => p,
        Err(e) => fail!(report, e),
    };
    report.destination.path = target.to_string_lossy().to_string();
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                fail!(report, format!("{}: {e}", parent.display()));
            }
        }
    }
    // An OST's blocks are compressed and a converted PST is plain, so the output can be
    // larger than the source. Two times is a ceiling seen in practice, not a rule.
    let needed = if mb.info().format == FileFormat::Unicode4k {
        mb.info().size_bytes * 2
    } else {
        mb.info().size_bytes + mb.info().size_bytes / 50
    };
    if let Err(e) = fsutil::check_space(&target, needed) {
        fail!(report, e);
    }
    let partial = fsutil::partial_path(&target);
    let partial_str = partial.to_string_lossy().to_string();

    let phase = if mb.info().format == FileFormat::Unicode && !mb.info().is_ost {
        "Copying blocks and rebuilding the index"
    } else {
        "Converting data streams to PST blocks"
    };
    if !t.phase(phase, true) {
        fail!(report, crate::CANCELLED.into());
    }
    let nodes = mb.nodes().to_vec();
    let blocks = mb.blocks().to_vec();
    let rebuilt = {
        let mut engine = t.engine();
        crate::repair::rebuild(mb.pst_mut(), &nodes, &blocks, &partial_str, &mut engine)
    };
    let rebuilt = match rebuilt {
        Ok(r) => r,
        Err(e) => {
            fsutil::discard_partial(&partial);
            fail!(report, e);
        }
    };
    report.output_counts.nodes = rebuilt.nodes;
    report.output_counts.blocks = rebuilt.blocks;
    report.dropped_nodes = rebuilt.dropped_nodes;
    report.dropped_blocks = rebuilt.dropped_blocks;
    report.skipped.extend(rebuilt.problems.iter().cloned());
    if rebuilt.converted && mb.store().is_some_and(|s| s.is_ost_store()) {
        report.recovery_actions.push(
            "The message store was an OST's. It was rewritten for a PST: the placeholder Outlook takes for a password was cleared.".into(),
        );
    }
    if rebuilt.converted {
        report.notes.push(format!(
            "Converted from {}. Every data stream was decoded and laid out again as a Unicode PST stores them, so this is a new file rather than a copy.",
            rebuilt.source
        ));
    }
    if !rebuilt.missing.is_empty() {
        report.errors.push(format!(
            "The output has no {}. That node's data did not survive in the source, so no index can point at it. The file will not open in Outlook; this program can still read it and export the mail.",
            rebuilt.missing.join(", no ")
        ));
    }

    // Allocation maps, so Outlook opens the file without SCANPST.
    let mut maps_written = false;
    if opts.write_allocation_maps {
        if !t.phase("Writing allocation maps", false) {
            fsutil::discard_partial(&partial);
            fail!(report, crate::CANCELLED.into());
        }
        match crate::amap::write_allocation_maps(&partial) {
            Ok(summary) => {
                maps_written = true;
                report.notes.push(summary);
            }
            Err(e) => report.warnings.push(format!(
                "Allocation maps could not be written ({e}); the file is left marked for SCANPST instead."
            )),
        }
    }

    // Validation, against the source's counts.
    if opts.validate {
        if !t.phase("Validating the output", true) {
            fsutil::discard_partial(&partial);
            fail!(report, crate::CANCELLED.into());
        }
        let expected = Expected {
            nodes: nodes.len(),
            folders: mb.info().folder_count,
            messages: mb.info().message_count,
            dropped_nodes: rebuilt.dropped_nodes,
            allocation_maps_written: maps_written,
        };
        let v = validate_output(&partial, &expected, &mut t.engine());
        report.output_counts.folders = v.folder_count;
        report.output_counts.messages = v.message_count;
        report.output_counts.attachments = v.attachments_read;
        report.validation = v;
    } else {
        report
            .notes
            .push("Validation was switched off for this job.".into());
    }

    if t.cancelled {
        fsutil::discard_partial(&partial);
        fail!(report, crate::CANCELLED.into());
    }
    if let Err(e) = fsutil::commit_partial(&partial, &target, opts.collision) {
        fail!(report, e);
    }
    report.destination.size_bytes = file_size(&target);
    report.destination.format = Some(FileFormat::Unicode);
    report.destination.is_ost = Some(false);
    let lost = report
        .source_counts
        .messages
        .saturating_sub(report.output_counts.messages);
    if opts.validate && lost > 0 {
        report.warnings.push(format!(
            "{lost} message(s) were too damaged to carry across. Their folders may still list them. If Outlook objects to the new file, run Microsoft's Inbox Repair Tool (SCANPST) over it once."
        ));
    }
    if report.destination.size_bytes > OUTLOOK_SIZE_LIMIT {
        report
            .warnings
            .push(crate::mailbox::size_issue(report.destination.size_bytes));
    }
    // Maps alone do not get a file opened: the store has to let Outlook in as well.
    let store_in_doubt = report
        .validation
        .checks
        .iter()
        .any(|c| c.name == STORE_CHECK && c.status != CheckStatus::Passed)
        || (!opts.validate && rebuilt.converted && !rebuilt.problems.is_empty());
    report.outlook = if !rebuilt.missing.is_empty() || store_in_doubt {
        OutlookCompatibility::Unverified
    } else if maps_written {
        OutlookCompatibility::MapsWritten
    } else {
        OutlookCompatibility::RequiresScanpst
    };

    let status =
        if !report.errors.is_empty() || report.validation.status == ValidationStatus::Failed {
            JobStatus::Failed
        } else if !report.warnings.is_empty()
            || !report.skipped.is_empty()
            || report.dropped_nodes > 0
            || report.validation.status == ValidationStatus::PassedWithWarnings
        {
            JobStatus::CompletedWithWarnings
        } else {
            JobStatus::Completed
        };
    if status == JobStatus::Failed && report.validation.status == ValidationStatus::Failed {
        report.errors.push(
            "The output did not pass validation. It was kept so the mail can still be exported from it, but it should not be trusted as a finished PST.".into(),
        );
    }
    report.finish(status);
    report
}

/// Export a selection to a directory in one of the mail formats.
pub fn run_export(id: &str, opts: &ExportOptions, on: Reporter) -> JobReport {
    let mut report = JobReport::new(id, JobKind::Export, &opts.source, &opts.destination);
    report.export_format = Some(opts.format);
    let mut t = Tracker::new(on);
    let src = Path::new(&opts.source);
    let dst = Path::new(&opts.destination);

    macro_rules! fail {
        ($r:expr, $e:expr) => {{
            let e: String = $e;
            if crate::is_cancelled(&e) {
                $r.finish(JobStatus::Cancelled);
            } else {
                $r.errors.push(e);
                $r.finish(JobStatus::Failed);
            }
            return $r;
        }};
    }

    if !t.phase("Opening source", false) {
        fail!(report, crate::CANCELLED.into());
    }
    let mut mb = match Mailbox::open(
        src,
        OpenOptions {
            salvage: opts.salvage,
            cache_dir: None,
        },
        &mut t.engine(),
    ) {
        Ok(m) => m,
        Err(e) => fail!(report, e),
    };
    fill_source(&mut report, &mb);

    let messages = mb.select(&opts.selection);
    if messages.is_empty() {
        fail!(report, "nothing is selected for export".into());
    }
    if let Err(e) = std::fs::create_dir_all(dst) {
        fail!(report, format!("{}: {e}", dst.display()));
    }

    if !t.phase("Writing messages", true) {
        fail!(report, crate::CANCELLED.into());
    }
    let result = crate::exporters::export_messages(&mut mb, &messages, dst, opts, &mut t.engine());
    let st = match result {
        Ok(s) => s,
        Err(e) => fail!(report, e),
    };
    report.files_written = st.files;
    report.output_counts.messages = st.messages;
    report.output_counts.attachments = st.attachments;
    report.output_counts.folders = st.folders;
    report.skipped.extend(st.errors.iter().cloned());
    if st.cancelled {
        report.notes.push(format!(
            "Stopped by the user after {} message(s). What was written is complete and valid.",
            st.messages
        ));
        report.finish(JobStatus::Cancelled);
        return report;
    }
    report.destination.size_bytes = st.bytes;
    let status = if st.messages == 0 && st.failed > 0 {
        JobStatus::Failed
    } else if st.failed > 0 || !report.warnings.is_empty() {
        JobStatus::CompletedWithWarnings
    } else {
        JobStatus::Completed
    };
    if st.failed > 0 {
        report.warnings.push(format!(
            "{} message(s) could not be written; they are listed under skipped items.",
            st.failed
        ));
    }
    report.finish(status);
    report
}

/// What is wrong with a file, and what a sweep would recover. Writes nothing.
pub fn run_verify(id: &str, source: &str, on: Reporter) -> JobReport {
    let mut report = JobReport::new(id, JobKind::Verify, source, "");
    let mut t = Tracker::new(on);

    if !t.phase("Opening source", false) {
        report.finish(JobStatus::Cancelled);
        return report;
    }
    let mut mb = match Mailbox::open(Path::new(source), OpenOptions::default(), &mut t.engine()) {
        Ok(m) => m,
        Err(e) => {
            report.errors.push(e);
            report.finish(JobStatus::Failed);
            return report;
        }
    };
    fill_source(&mut report, &mb);

    if !t.phase("Checking every block against its checksum", true) {
        report.finish(JobStatus::Cancelled);
        return report;
    }
    let blocks = mb.blocks().to_vec();
    let before = mb.pst_mut().problem_count();
    let (mut ok, mut bad) = (0usize, 0usize);
    {
        let mut engine = t.engine();
        let total = blocks.len() as u64;
        for (i, b) in blocks.iter().enumerate() {
            if !engine(i as u64 + 1, total) {
                report.finish(JobStatus::Cancelled);
                return report;
            }
            match mb.pst_mut().block(b.bid) {
                Ok(_) => ok += 1,
                Err(_) => bad += 1,
            }
        }
    }
    let rotten = mb.pst_mut().problem_count().saturating_sub(before);
    report.notes.push(format!(
        "{ok} blocks read, {bad} unreadable, {rotten} failed their checksum."
    ));

    if !t.phase("Sweeping for surviving index pages", false) {
        report.finish(JobStatus::Cancelled);
        return report;
    }
    let r = mb.pst_mut().scan();
    report.notes.push(format!(
        "{} pages swept, {} of them index pages ({} node, {} block), {} failed their checksum, {} superseded entries, {} unresolved.",
        r.pages_scanned,
        r.nbt_pages + r.bbt_pages,
        r.nbt_pages,
        r.bbt_pages,
        r.damaged_pages,
        r.superseded,
        r.unresolved
    ));
    let known: std::collections::HashSet<u32> = mb.nodes().iter().map(|n| n.nid).collect();
    let extra: Vec<&crate::ndb::Node> =
        r.nodes.iter().filter(|n| !known.contains(&n.nid)).collect();
    if extra.is_empty() {
        report
            .notes
            .push("Sweeping finds nothing the index has lost: the two agree.".into());
    } else {
        let msgs = extra.iter().filter(|n| n.nid_type() == 0x04).count();
        let folders = extra.iter().filter(|n| n.nid_type() == 0x02).count();
        report.notes.push(format!(
            "Sweeping recovers {} node(s) the index cannot reach: {msgs} message(s) and {folders} folder(s). Open the file in salvage mode to use them; they are usually deleted items whose index entries were dropped.",
            extra.len()
        ));
    }

    if !t.phase("Carving blocks out of the file", false) {
        report.finish(JobStatus::Cancelled);
        return report;
    }
    let carved = mb.pst_mut().carve().len();
    report.notes.push(format!(
        "{carved} blocks can be carved out of the file with no index at all."
    ));

    // The folders' own tables against the index's parent pointers.
    if !t.phase("Cross-checking folder tables", false) {
        report.finish(JobStatus::Cancelled);
        return report;
    }
    let nodes = mb.nodes().to_vec();
    let by_nid: std::collections::BTreeMap<u32, crate::ndb::Node> =
        nodes.iter().map(|n| (n.nid, *n)).collect();
    let (mut compared, mut disagree) = (0usize, 0usize);
    let (mut stale, mut unlisted) = (0usize, 0usize);
    for f in nodes.iter().filter(|n| n.nid_type() == 0x02) {
        for (table_type, want) in [
            (0x0Du32, [0x02u8, 0x03].as_slice()),
            (0x0E, [0x04].as_slice()),
        ] {
            let Some(tnode) = by_nid.get(&((f.nid & !0x1F) | table_type)) else {
                continue;
            };
            let Ok(tc) = crate::ltp::read_tc(mb.pst_mut(), tnode.bid_data, tnode.bid_sub) else {
                continue;
            };
            let listed: std::collections::BTreeSet<u32> = tc.rows.iter().map(|r| r.id).collect();
            let pointed: std::collections::BTreeSet<u32> = nodes
                .iter()
                .filter(|n| want.contains(&n.nid_type()) && n.nid_parent == f.nid && n.nid != f.nid)
                .map(|n| n.nid)
                .collect();
            compared += 1;
            if listed != pointed {
                disagree += 1;
                let only_listed = listed.difference(&pointed).count();
                let only_pointed = pointed.difference(&listed).count();
                stale += only_listed;
                unlisted += only_pointed;
                report.warnings.push(format!(
                    "folder 0x{:X}: its own table and the node parents disagree ({only_listed} only in the table, {only_pointed} only by parent)",
                    f.nid
                ));
            }
        }
    }
    report.notes.push(format!(
        "{compared} folder tables cross-checked against the node parents, {disagree} disagreed."
    ));

    // The maps Outlook allocates from, against what the index says is in use.
    let mut maps = None;
    if mb.info().format == FileFormat::Unicode && !mb.info().is_ost && mb.info().amap_valid {
        if !t.phase("Checking the allocation maps", true) {
            report.finish(JobStatus::Cancelled);
            return report;
        }
        match crate::amap::check_allocation_maps(mb.pst_mut(), &blocks, &mut t.engine()) {
            Ok(m) => {
                report.notes.push(format!(
                    "{} allocation maps checked: {} damaged, {} block(s) or page(s) in use that they call free, {} overlapping.",
                    m.maps, m.damaged_maps, m.called_free, m.overlapping
                ));
                maps = Some(m);
            }
            Err(e) if crate::is_cancelled(&e) => {
                report.finish(JobStatus::Cancelled);
                return report;
            }
            Err(e) => report
                .notes
                .push(format!("Allocation maps not checked: {e}.")),
        }
    }

    // The reader's accumulated problems, before the messages are read: every damaged
    // block was counted above and would be counted again.
    report.corruption = mb.pst_mut().warnings.clone();
    report.corruption_count = mb.pst_mut().problem_count();

    // A block can match its checksum and still hold a message that makes no sense.
    if !t.phase("Reading every message", true) {
        report.finish(JobStatus::Cancelled);
        return report;
    }
    let messages: Vec<u32> = nodes
        .iter()
        .filter(|n| n.nid_type() == 0x04)
        .map(|n| n.nid)
        .collect();
    let (mut unreadable, mut incomplete, mut attachments) = (0usize, 0usize, 0usize);
    {
        let mut engine = t.engine();
        for (i, nid) in messages.iter().enumerate() {
            if !engine(i as u64 + 1, messages.len() as u64) {
                report.finish(JobStatus::Cancelled);
                return report;
            }
            match mb.message(*nid) {
                Ok(m) => {
                    attachments += m.attachments.len();
                    incomplete += usize::from(!m.problems.is_empty());
                }
                Err(e) => {
                    unreadable += 1;
                    if unreadable <= 50 {
                        report
                            .corruption
                            .push(format!("message 0x{nid:X} cannot be read: {e}"));
                    }
                }
            }
        }
    }
    report.corruption_count += unreadable;
    report.output_counts.attachments = attachments;
    report.notes.push(format!(
        "{} messages read, {unreadable} unreadable, {incomplete} with parts missing, {attachments} attachments listed.",
        messages.len() - unreadable
    ));

    let verdict = judge(
        mb.info(),
        &Findings {
            bad,
            rotten,
            stale,
            unlisted,
            unreadable,
            incomplete,
            maps,
        },
    );
    let status = if verdict.level == VerdictLevel::Clean && report.corruption.is_empty() {
        JobStatus::Completed
    } else {
        JobStatus::CompletedWithWarnings
    };
    report.verdict = Some(verdict);
    report.finish(status);
    report
}

/// What the passes of a verification counted.
#[derive(Default)]
struct Findings {
    bad: usize,
    rotten: usize,
    /// Entries in folder tables for items that are not there.
    stale: usize,
    /// Items that are there, in folders whose tables do not list them.
    unlisted: usize,
    unreadable: usize,
    incomplete: usize,
    maps: Option<crate::amap::MapCheck>,
}

/// Turn the counts into an answer a person can act on.
fn judge(info: &FileInfo, f: &Findings) -> Verdict {
    let mut damage: Vec<String> = Vec::new();
    let mut count = |n: usize, what: &str| {
        if n > 0 {
            damage.push(format!("{n} {what}"));
        }
    };
    count(f.bad, "data block(s) named in the index cannot be read.");
    count(f.rotten, "data block(s) fail their checksum.");
    count(f.unreadable, "message(s) cannot be read.");
    count(f.incomplete, "message(s) have parts missing.");
    if let Some(m) = &f.maps {
        count(m.damaged_maps as usize, "allocation map(s) are damaged.");
        count(
            m.called_free,
            "block(s) or page(s) in use are marked as free space.",
        );
        count(m.overlapping, "block(s) or page(s) overlap another.");
    }
    let structural = info
        .warnings
        .iter()
        .filter(|w| !w.contains("allocation map"))
        .count();
    count(structural, "problem(s) with the header, index or folders.");
    if info.index_source == IndexSource::Recovered {
        damage.push("The file's own index is unusable; what is shown was recovered.".into());
    }
    if !info.essentials_missing.is_empty() {
        damage.push(format!("Missing: {}.", info.essentials_missing.join(", ")));
    }

    // Folder lists out of step with the contents are not lost data, and a rebuild carries
    // the lists across as they are, so they are kept apart from damage. Outlook keeps an
    // OST in step with a server, so there the warnings mention it and the verdict does not.
    let mut lists: Vec<String> = Vec::new();
    if !info.is_ost {
        if f.unlisted > 0 {
            lists.push(format!(
                "{} item(s) are in the file but not in their folder's own list, so Outlook may not show them. OST/PST Studio does.",
                f.unlisted
            ));
        }
        if f.stale > 0 {
            lists.push(format!(
                "{} listed item(s) no longer exist, usually because earlier damage took them.",
                f.stale
            ));
        }
    }

    let over_limit = !info.is_ost && info.size_bytes > OUTLOOK_SIZE_LIMIT;
    let lists_only = damage.is_empty() && info.outlook_issues.is_empty() && !lists.is_empty();
    let level = if !damage.is_empty() {
        VerdictLevel::Damaged
    } else if lists_only || !info.outlook_issues.is_empty() {
        VerdictLevel::OutlookIssue
    } else {
        VerdictLevel::Clean
    };
    let mut next: Vec<String> = Vec::new();
    match (level, info.is_ost) {
        _ if lists_only => next.push(
            "The file can be used as it is. If Outlook objects to it, or does not show something you can see here, make a copy and run Microsoft's Inbox Repair Tool (SCANPST) over the copy: it rebuilds folder lists. Repair to a new PST does not.".into(),
        ),
        (VerdictLevel::Clean, true) => next.push(
            "Outlook cannot open an OST from another profile. Use Convert OST to PST and open the result.".into(),
        ),
        (VerdictLevel::Clean, false) => next.push(
            "This is OST/PST Studio's verdict, not Outlook's, which runs checks of its own. If Outlook still asks to repair the file, use Repair to a new PST and open the copy.".into(),
        ),
        (_, true) => next.push(
            "Use Convert OST to PST. Whatever can still be read goes into a new file, and the report names anything left out.".into(),
        ),
        (_, false) => next.push(
            "Use Repair to a new PST, then open the new file in Outlook. This file is not changed, so keep it until you have checked the copy.".into(),
        ),
    }
    if level == VerdictLevel::Damaged {
        next.push(
            "If mail is missing from the copy, open this file in salvage mode, or export the folders you need as EML, MSG or MBOX.".into(),
        );
    }
    if over_limit {
        next.push(
            "Repair leaves unused space behind, so the copy can be smaller. If it is still over 50 GB, export some folders and work from those, or ask whoever manages Outlook about the MaxLargeFileSize setting.".into(),
        );
    }
    let mut findings = damage;
    findings.extend(info.outlook_issues.iter().cloned());
    findings.extend(lists);
    Verdict {
        level,
        headline: match level {
            VerdictLevel::Clean => "No damage found.",
            VerdictLevel::OutlookIssue if lists_only => {
                "The contents are intact, but a folder list is out of step."
            }
            VerdictLevel::OutlookIssue => "No damage found, but Outlook may refuse this file.",
            VerdictLevel::Damaged => "Damage found.",
        }
        .into(),
        findings,
        next_steps: next,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndb::{crc32, Pst};

    const PST: &str = "../../fixtures/data/dist-list.pst";
    const OST: &str = "../../fixtures/data/example-2013.ost";

    fn fixture(path: &str) -> bool {
        let there = Path::new(path).exists();
        if !there {
            eprintln!("skipping: run scripts/fetch-fixtures.ps1");
        }
        there
    }

    fn temp(name: &str) -> String {
        let p = std::env::temp_dir().join(format!("ostpst-jobs-{}-{name}", std::process::id()));
        p.to_str().unwrap().to_string()
    }

    fn rebuild(kind: JobKind, from: &str, to: &str) -> JobReport {
        let opts = ConvertOptions {
            source: from.into(),
            destination: to.into(),
            salvage: false,
            collision: Collision::Overwrite,
            validate: true,
            write_allocation_maps: true,
        };
        run_convert("t", kind, &opts, &mut |_| true)
    }

    fn verify(path: &str) -> (JobReport, Verdict) {
        let r = run_verify("t", path, &mut |_| true);
        let v = r
            .verdict
            .clone()
            .expect("a finished verification has a verdict");
        (r, v)
    }

    fn quick_check(path: &str) -> FileInfo {
        Mailbox::open(
            Path::new(path),
            OpenOptions::default(),
            &mut crate::silent(),
        )
        .unwrap()
        .info()
        .clone()
    }

    /// GitHub issue #2: a file Outlook wanted repaired was called healthy. Opening a file
    /// does not read the messages, so damage inside one is only found by verifying, and
    /// verifying has to say so in as many words. A repair then has to get rid of it.
    #[test]
    fn damage_inside_a_message_is_found_by_verifying_and_gone_after_a_repair() {
        if !fixture(PST) {
            return;
        }
        let (bad, fixed) = (temp("rot.pst"), temp("rot-fixed.pst"));
        let mut pst = Pst::open(PST).unwrap();
        let message = pst.nodes().into_iter().find(|n| n.nid_type() == 4).unwrap();
        let block = pst
            .blocks()
            .into_iter()
            .find(|b| b.bid & !1 == message.bid_data & !1)
            .unwrap();
        let mut file = std::fs::read(PST).unwrap();
        file[block.ib as usize + 40] ^= 0xFF;
        std::fs::write(&bad, &file).unwrap();

        assert_eq!(quick_check(&bad).health, HealthStatus::Healthy);
        let (r, v) = verify(&bad);
        assert_eq!(v.level, VerdictLevel::Damaged, "{v:?}");
        assert!(
            v.findings.iter().any(|f| f.contains("fail their checksum")),
            "{v:?}"
        );
        assert!(
            v.next_steps
                .iter()
                .any(|n| n.contains("Repair to a new PST")),
            "{v:?}"
        );
        assert_eq!(r.status, JobStatus::CompletedWithWarnings);

        let r = rebuild(JobKind::Repair, &bad, &fixed);
        assert_eq!(r.dropped_blocks, 1, "the damaged block is left out");
        assert!(
            r.warnings.iter().any(|w| w.starts_with("1 message(s)")),
            "the loss is said out loud: {:?}",
            r.warnings
        );
        // What is left is the folder's entry for the lost message, and the advice is no
        // longer to repair.
        let (_, v) = verify(&fixed);
        assert_eq!(v.findings.len(), 1, "{v:?}");
        assert_eq!(v.level, VerdictLevel::OutlookIssue, "{v:?}");
        assert!(v.findings[0].contains("no longer exist"), "{v:?}");
        assert!(
            v.next_steps[0].contains("SCANPST") && !v.next_steps[0].starts_with("Use Repair"),
            "{v:?}"
        );
        let _ = (std::fs::remove_file(bad), std::fs::remove_file(fixed));
    }

    /// The header can say outright that Outlook will want a repair. That used to show as
    /// healthy too.
    #[test]
    fn a_file_not_closed_cleanly_is_not_called_healthy() {
        if !fixture(PST) {
            return;
        }
        let (bad, fixed) = (temp("unclean.pst"), temp("unclean-fixed.pst"));
        let mut file = std::fs::read(PST).unwrap();
        file[248] = 0; // fAMapValid
        let partial = crc32(&file[8..8 + 471]);
        file[4..8].copy_from_slice(&partial.to_le_bytes());
        let full = crc32(&file[8..8 + 516]);
        file[524..528].copy_from_slice(&full.to_le_bytes());
        std::fs::write(&bad, &file).unwrap();

        let info = quick_check(&bad);
        assert_eq!(info.health, HealthStatus::OutlookIssue);
        assert_eq!(info.outlook_issues.len(), 1, "{:?}", info.outlook_issues);
        let (r, v) = verify(&bad);
        assert_eq!(v.level, VerdictLevel::OutlookIssue, "{v:?}");
        assert_eq!(r.status, JobStatus::CompletedWithWarnings);

        let r = rebuild(JobKind::Repair, &bad, &fixed);
        assert_eq!(r.status, JobStatus::Completed, "{}", r.to_text());
        assert_eq!(r.outlook, OutlookCompatibility::MapsWritten);
        assert_eq!(quick_check(&fixed).health, HealthStatus::Healthy);
        let (r, v) = verify(&fixed);
        assert_eq!(v.level, VerdictLevel::Clean, "{v:?}");
        assert_eq!(r.status, JobStatus::Completed);
        let _ = (std::fs::remove_file(bad), std::fs::remove_file(fixed));
    }

    /// The whole job on an OST: the store check is part of the validation, it passes, and
    /// the result verifies clean.
    #[test]
    fn a_converted_ost_passes_the_store_check_and_verifies_clean() {
        if !fixture(OST) {
            return;
        }
        let out = temp("converted.pst");
        let r = rebuild(JobKind::Convert, OST, &out);
        assert_eq!(r.status, JobStatus::Completed, "{}", r.to_text());
        assert_eq!(r.outlook, OutlookCompatibility::MapsWritten);
        let store = r
            .validation
            .checks
            .iter()
            .find(|c| c.name == STORE_CHECK)
            .expect("the store is checked");
        assert_eq!(store.status, CheckStatus::Passed, "{}", store.detail);
        assert!(store.detail.starts_with("no password"), "{}", store.detail);
        let (_, v) = verify(&out);
        assert_eq!(v.level, VerdictLevel::Clean, "{v:?}");
        let _ = std::fs::remove_file(out);
    }

    /// Seen in a real mailbox: a message Outlook stored but never entered in the folder's
    /// table. Nothing is lost, so it is not called damage, and on an OST it is not held
    /// against the file at all.
    #[test]
    fn a_folder_list_out_of_step_is_not_called_damage() {
        if !fixture(PST) {
            return;
        }
        let mut info = quick_check(PST);
        let f = Findings {
            unlisted: 1,
            stale: 1,
            ..Default::default()
        };
        let v = judge(&info, &f);
        assert_eq!(v.level, VerdictLevel::OutlookIssue);
        assert_eq!((v.findings.len(), v.next_steps.len()), (2, 1), "{v:?}");
        assert!(v.headline.contains("intact"), "{v:?}");
        // With real damage as well, the damage leads.
        let worse = judge(&info, &Findings { rotten: 1, ..f });
        assert_eq!(worse.level, VerdictLevel::Damaged);
        assert!(worse.findings[0].contains("checksum"), "{worse:?}");
        info.is_ost = true;
        let ost = Findings {
            unlisted: 1,
            ..Default::default()
        };
        assert_eq!(judge(&info, &ost).level, VerdictLevel::Clean);
    }

    /// Past 50 GB Outlook has a limit of its own, however sound the file is. Nothing that
    /// size can be a fixture, so the judgement is driven directly.
    #[test]
    fn a_pst_over_outlooks_size_limit_is_pointed_out() {
        if !fixture(PST) {
            return;
        }
        let mut info = quick_check(PST);
        assert!(info.outlook_issues.is_empty());
        info.size_bytes = OUTLOOK_SIZE_LIMIT + 1;
        info.outlook_issues = vec![crate::mailbox::size_issue(info.size_bytes)];
        let v = judge(&info, &Findings::default());
        assert_eq!(v.level, VerdictLevel::OutlookIssue);
        assert!(v.findings[0].contains("50 GB"), "{v:?}");
        assert!(
            v.next_steps.iter().any(|n| n.contains("MaxLargeFileSize")),
            "{v:?}"
        );
        // An OST is converted, not opened, so the limit is not its problem.
        info.is_ost = true;
        info.outlook_issues.clear();
        assert_eq!(
            judge(&info, &Findings::default()).level,
            VerdictLevel::Clean
        );
    }
}
