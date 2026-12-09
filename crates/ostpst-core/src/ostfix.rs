//! Make an OST's store and folders look to Outlook the way a PST's do.
//!
//! An OST is Exchange's cache, and the things Outlook uses to find its way around a
//! store are Exchange's: every entry id on the message store and on the folders names
//! the Exchange store's GUID, not this file's record key. A PST reader resolves an entry
//! id by matching that GUID against the store it has open, so an id carrying a foreign
//! GUID points nowhere. The first conversion opened in Outlook (upstream issue #1) showed
//! what the store needs; opening the folders showed the rest: Outlook sat spinning on a
//! folder whose special-folder links (`PidTagIpmAppointmentEntryId` and friends) all
//! pointed into a store it could not find.
//!
//! So three things are rewritten, and only these. The **message store** gets the entry
//! ids MS-PST 2.4.3.1 requires plus the optional ones a PST normally carries (Outbox,
//! Sent Items, Views, Common Views), each pointing at the OST folder of that role, and
//! loses the properties that carry Exchange ids. The **root folder** and the **Inbox** get
//! the special-folder entry ids a PST keeps there (Calendar, Contacts, Journal, Notes,
//! Tasks, Reminders, Drafts), resolved by container class and name among the OST's own
//! folders. Any **other folder** that carries one of those tags with a foreign id has it
//! removed, because a link that points nowhere is worse than none: Outlook creates a
//! fresh special folder when a link is absent, and spins when it is wrong.
//!
//! Nothing else about a folder changes, and no message is touched.
//!
//! **None of this may depend on the language Outlook ran in.** An Italian Outlook calls
//! the mailbox root "Radice - Cassetta postale", and up to version 0.1.3 the lookup
//! wanted "Root - Mailbox": it failed, the store went across unchanged, and Outlook asked
//! for a password nobody had set (GitHub issue #1), because an OST's store carries -1
//! where a PST keeps the checksum of its password. So the mailbox is found by name, then
//! by the node ids Outlook gives the folders it creates with the file, then by shape.
//! Calendar, Contacts and the like go by container class. Where a role still cannot be
//! told, its link is left out rather than guessed: the wrong folder linked as Deleted
//! Items is a folder Outlook may empty. And whatever else fails, the password goes.

use crate::convert::Hnid;
use crate::foldernames::kind_of;
use crate::ltp::{bth_records, is_inline, read_node_pc, Heap, Value, NID_ROOT_FOLDER};
use crate::model::FolderKind;
use crate::ndb::{Node, Pst};
use std::collections::{BTreeMap, HashMap};

const PID_RECORD_KEY: u16 = 0x0FF9;
const PID_DISPLAY_NAME: u16 = 0x3001;
const PID_CONTAINER_CLASS: u16 = 0x3613;
const PID_VALID_FOLDER_MASK: u16 = 0x35DF;
const PID_IPM_SUBTREE: u16 = 0x35E0;
const PID_IPM_OUTBOX: u16 = 0x35E2;
const PID_WASTEBASKET: u16 = 0x35E3;
const PID_IPM_SENTMAIL: u16 = 0x35E4;
const PID_IPM_VIEWS: u16 = 0x35E5;
const PID_IPM_COMMON_VIEWS: u16 = 0x35E6;
const PID_FINDER: u16 = 0x35E7;
const PID_PST_PASSWORD: u16 = 0x67FF;
/// The OST's own store GUID, which is what every Exchange entry id in it names.
const PID_OST_STORE_GUID: u16 = 0x6615;
/// A string the OST keeps on its store that is not text in a PST.
const PID_OST_JUNK_STRING: u16 = 0x6812;
const PID_ITEM_PROC_SEARCH: u16 = 0x3416;
const PID_IPM_APPOINTMENT: u16 = 0x36D0;
const PID_IPM_CONTACT: u16 = 0x36D1;
const PID_IPM_JOURNAL: u16 = 0x36D2;
const PID_IPM_NOTE: u16 = 0x36D3;
const PID_IPM_TASK: u16 = 0x36D4;
const PID_REM_SEARCH: u16 = 0x36D5;
const PID_IPM_DRAFTS: u16 = 0x36D7;
const PID_ADDITIONAL_REN: u16 = 0x36D8;
const PID_ADDITIONAL_REN_EX: u16 = 0x36D9;
const PID_FREEBUSY_ENTRYIDS: u16 = 0x36E4;
const PID_OST_FOLDER_LINK: u16 = 0x6814;
const PID_OST_STORE_LINK: u16 = 0x681B;
const NID_MESSAGE_STORE: u32 = 0x21;
const NID_TYPE_FOLDER: u8 = 0x02;
const NID_TYPE_SEARCH_FOLDER: u8 = 0x03;
const NID_TYPE_RECEIVE_FOLDER_TABLE: u8 = 0x0B;
const NID_TYPE_MESSAGE: u8 = 0x04;

/// What an OST's store holds where a PST keeps the checksum of its password. Outlook
/// takes it for a password in a PST, and an empty entry does not match it.
const OST_PASSWORD: u32 = 0xFFFF_FFFF;

// The ids Outlook gives the folders it creates along with an OST, always in this order:
// the public store's four from 0x2002, then the mailbox's. The same in an IMAP account's
// OST from Outlook 2013 and an Exchange one from Outlook 2016, and no name is involved.
const OST_MAILBOX: u32 = 0x20A2;
const OST_COMMON_VIEWS: u32 = 0x20C2;
const OST_FINDER: u32 = 0x20E2;
const OST_VIEWS: u32 = 0x2122;
const OST_SUBTREE: u32 = 0x2142;
const OST_DELETED: u32 = 0x2162;
const OST_INBOX: u32 = 0x2182;
const OST_OUTBOX: u32 = 0x21A2;
const OST_SENT: u32 = 0x21C2;

// PidTagValidFolderMask bits, MS-OXCSTOR.
const MASK_SUBTREE: u32 = 0x01;
const MASK_INBOX: u32 = 0x02;
const MASK_OUTBOX: u32 = 0x04;
const MASK_WASTEBASKET: u32 = 0x08;
const MASK_SENTMAIL: u32 = 0x10;
const MASK_VIEWS: u32 = 0x20;
const MASK_COMMON_VIEWS: u32 = 0x40;
const MASK_FINDER: u32 = 0x80;

/// The tags whose value is an entry id, on the store or on a folder.
const ENTRY_ID_TAGS: [u16; 14] = [
    PID_ITEM_PROC_SEARCH,
    PID_IPM_SUBTREE,
    PID_IPM_OUTBOX,
    PID_WASTEBASKET,
    PID_IPM_SENTMAIL,
    PID_IPM_VIEWS,
    PID_IPM_COMMON_VIEWS,
    PID_FINDER,
    PID_IPM_APPOINTMENT,
    PID_IPM_CONTACT,
    PID_IPM_JOURNAL,
    PID_IPM_NOTE,
    PID_IPM_TASK,
    PID_REM_SEARCH,
];

#[derive(Clone)]
struct FolderMeta {
    nid: u32,
    parent: u32,
    search: bool,
    name: String,
    class: String,
}

/// What Outlook will find on a message store: whether it will ask for a password, and
/// whether the links it needs lead anywhere in this file.
#[derive(Debug, Clone, Default)]
pub struct StoreCheck {
    /// The checksum of the password, 0 for none.
    pub password: u32,
    /// The folder each required link names, when it is a folder in this very file.
    pub subtree: Option<u32>,
    pub wastebasket: Option<u32>,
    pub finder: Option<u32>,
    /// The store still names the Exchange store it was a cache of.
    pub names_ost: bool,
}

impl StoreCheck {
    pub fn read(pst: &mut Pst, nodes: &[Node]) -> Result<StoreCheck, String> {
        let store = nodes
            .iter()
            .find(|n| n.nid == NID_MESSAGE_STORE)
            .ok_or("the file has no message store node")?;
        let pc = read_node_pc(pst, store)?;
        let key = match pc.props.get(&PID_RECORD_KEY) {
            Some(Value::Bytes(k)) if k.len() == 16 => Some(k.clone()),
            _ => None,
        };
        let link = |tag: u16| -> Option<u32> {
            let Some(Value::Bytes(e)) = pc.props.get(&tag) else {
                return None;
            };
            if e.len() != 24 || Some(&e[4..20]) != key.as_deref() {
                return None;
            }
            let nid = u32::from_le_bytes([e[20], e[21], e[22], e[23]]);
            nodes
                .iter()
                .any(|n| {
                    n.nid == nid && matches!(n.nid_type(), NID_TYPE_FOLDER | NID_TYPE_SEARCH_FOLDER)
                })
                .then_some(nid)
        };
        Ok(StoreCheck {
            password: pc.int(PID_PST_PASSWORD).unwrap_or(0) as u32,
            subtree: link(PID_IPM_SUBTREE),
            wastebasket: link(PID_WASTEBASKET),
            finder: link(PID_FINDER),
            names_ost: pc.props.contains_key(&PID_OST_STORE_GUID),
        })
    }

    /// The password is the one every OST carries, so nobody ever set it.
    pub fn placeholder_password(&self) -> bool {
        self.password == OST_PASSWORD
    }

    /// This is an OST's store, whatever the file around it says: what version 0.1.3 and
    /// earlier (and other converters) left in a PST when they copied it unchanged.
    pub fn is_ost_store(&self) -> bool {
        self.placeholder_password() || (self.names_ost && self.subtree.is_none())
    }
}

/// How the message store has to be handled on its way into a PST.
pub(crate) enum StoreFix {
    /// It already is a PST's store. Copied, with whatever password its owner set.
    Copy,
    /// An OST's: the links are built for this file and the placeholder password cleared.
    Relink(Box<Special>),
    /// Only the placeholder password is cleared. Either Outlook has already given the
    /// store links that work, or no folder could be found to link to.
    ClearPassword,
}

/// Decide what the store needs, and say in `problems` what could not be done.
pub(crate) fn plan(pst: &mut Pst, nodes: &[Node], problems: &mut Vec<String>) -> StoreFix {
    let check = StoreCheck::read(pst, nodes);
    let large_page = !pst.is_small_page() && !pst.is_ansi();
    if !pst.is_ost && !large_page {
        match &check {
            Ok(c) if c.is_ost_store() => {
                // Once Outlook or SCANPST has been over such a file its links can be good,
                // and if there is mail under them that is the tree the owner knows.
                if c.subtree.is_some_and(|top| messages_under(nodes, top) > 0) {
                    return StoreFix::ClearPassword;
                }
            }
            _ => return StoreFix::Copy,
        }
    }
    match Special::resolve(pst, nodes) {
        Ok(s) => {
            for (role, found) in [("Deleted Items", s.wastebasket), ("Finder", s.finder)] {
                if found.is_none() {
                    problems.push(format!(
                        "No {role} folder could be identified, so the message store has no \
                         link to one. Outlook may add its own or ask to repair the file."
                    ));
                }
            }
            StoreFix::Relink(Box::new(s))
        }
        Err(e) => {
            problems.push(format!(
                "The folder links Outlook needs could not be built ({e}). All the mail is in \
                 the file, but Outlook may show an empty mailbox until the Inbox Repair Tool \
                 (SCANPST) has been run over it."
            ));
            StoreFix::ClearPassword
        }
    }
}

/// How many messages sit in a folder or anywhere below it.
fn messages_under(nodes: &[Node], top: u32) -> usize {
    let parent: HashMap<u32, u32> = nodes
        .iter()
        .filter(|n| n.nid_type() == NID_TYPE_FOLDER)
        .map(|n| (n.nid, n.nid_parent))
        .collect();
    nodes
        .iter()
        .filter(|n| n.nid_type() == NID_TYPE_MESSAGE && is_under(&parent, n.nid_parent, top))
        .count()
}

/// True when `nid` is `top` or below it. The depth is capped because a damaged index can
/// make folders each other's parents.
fn is_under(parent: &HashMap<u32, u32>, mut nid: u32, top: u32) -> bool {
    for _ in 0..256 {
        if nid == top {
            return true;
        }
        match parent.get(&nid) {
            Some(p) if *p != nid => nid = *p,
            _ => return false,
        }
    }
    false
}

/// The store exactly as it was, but for the password no one set.
pub(crate) fn without_placeholder(pst: &mut Pst, store: &Node) -> Result<RawProps, String> {
    let (_, mut props) = raw_props(pst, store.bid_data)?;
    props.insert(PID_PST_PASSWORD, (0x0003, Hnid::Inline(0)));
    name_store(&mut props);
    Ok(props)
}

/// A store with no display name shows up in Outlook as a blank line.
fn name_store(props: &mut RawProps) {
    let named = matches!(props.get(&PID_DISPLAY_NAME), Some((_, Hnid::Heap(b))) if !b.is_empty());
    if !named {
        let name: Vec<u8> = "Personal Folders"
            .encode_utf16()
            .flat_map(|c| c.to_le_bytes())
            .collect();
        props.insert(PID_DISPLAY_NAME, (0x001F, Hnid::Heap(name)));
    }
}

/// Every folder role a PST links to, resolved among the OST's folders.
pub struct Special {
    record_key: Vec<u8>,
    ost_guid: Option<Vec<u8>>,
    pub subtree: u32,
    pub wastebasket: Option<u32>,
    pub finder: Option<u32>,
    pub inbox: Option<u32>,
    pub outbox: Option<u32>,
    pub sentmail: Option<u32>,
    pub views: Option<u32>,
    pub common_views: Option<u32>,
    pub drafts: Option<u32>,
    pub appointment: Option<u32>,
    pub contact: Option<u32>,
    pub journal: Option<u32>,
    pub note: Option<u32>,
    pub task: Option<u32>,
    pub reminders: Option<u32>,
    pub item_proc: Option<u32>,
    has_receive_table: bool,
}

/// A property context's records as stored: property type and where the value lives.
pub(crate) type RawProps = BTreeMap<u16, (u16, Hnid)>;

/// A property context's records, exactly as stored, keyed by property id.
pub(crate) fn raw_props(pst: &mut Pst, bid_data: u64) -> Result<(Heap, RawProps), String> {
    let heap = crate::ltp::node_heap(pst, bid_data)?;
    let (_, records) = bth_records(&heap)?;
    let mut props = BTreeMap::new();
    for r in records.iter().filter(|r| r.len() >= 8) {
        let (id, ptype) = (
            u16::from_le_bytes([r[0], r[1]]),
            u16::from_le_bytes([r[2], r[3]]),
        );
        let raw = u32::from_le_bytes([r[4], r[5], r[6], r[7]]);
        let v = if is_inline(ptype) {
            Hnid::Inline(raw)
        } else if raw & 0x1F == 0 {
            Hnid::Heap(heap.item(raw)?.to_vec())
        } else {
            Hnid::Sub(raw)
        };
        props.insert(id, (ptype, v));
    }
    Ok((heap, props))
}

impl Special {
    /// Work out which OST folder plays which role. Fails only when the store cannot be
    /// read or the mailbox itself cannot be found.
    pub fn resolve(pst: &mut Pst, nodes: &[Node]) -> Result<Special, String> {
        let store = nodes
            .iter()
            .find(|n| n.nid == NID_MESSAGE_STORE)
            .ok_or("the file has no message store node")?;
        let (_, store_props) = raw_props(pst, store.bid_data)?;
        let record_key = match store_props.get(&PID_RECORD_KEY) {
            Some((_, Hnid::Heap(k))) if k.len() == 16 => k.clone(),
            _ => {
                return Err("the message store has no record key, so no folder can be named".into())
            }
        };
        let ost_guid = match store_props.get(&PID_OST_STORE_GUID) {
            Some((_, Hnid::Heap(g))) if g.len() == 16 => Some(g.clone()),
            _ => None,
        };

        let mut folders: Vec<FolderMeta> = Vec::new();
        for n in nodes
            .iter()
            .filter(|n| matches!(n.nid_type(), NID_TYPE_FOLDER | NID_TYPE_SEARCH_FOLDER))
        {
            if n.nid == NID_ROOT_FOLDER {
                continue;
            }
            let Ok(pc) = read_node_pc(pst, n) else {
                continue;
            };
            folders.push(FolderMeta {
                nid: n.nid,
                parent: n.nid_parent,
                search: n.nid_type() == NID_TYPE_SEARCH_FOLDER,
                name: pc.str(PID_DISPLAY_NAME).unwrap_or("").to_string(),
                class: pc
                    .str(PID_CONTAINER_CLASS)
                    .unwrap_or("")
                    .to_ascii_lowercase(),
            });
        }
        let has_receive_table = nodes
            .iter()
            .any(|n| n.nid_type() == NID_TYPE_RECEIVE_FOLDER_TABLE);
        Special::assign(record_key, ost_guid, &folders, has_receive_table)
    }

    /// The decision itself, on the folders alone.
    fn assign(
        record_key: Vec<u8>,
        ost_guid: Option<Vec<u8>>,
        folders: &[FolderMeta],
        has_receive_table: bool,
    ) -> Result<Special, String> {
        let subtree =
            find_subtree(folders).ok_or("no folder in the file looks like the top of a mailbox")?;
        let mailbox = folders
            .iter()
            .find(|f| f.nid == subtree)
            .map(|f| f.parent)
            .unwrap_or(NID_ROOT_FOLDER);
        // The ids mean something only in a file laid out the way Outlook lays an OST out.
        let standard = mailbox == OST_MAILBOX && subtree == OST_SUBTREE;

        // One of the folders Outlook creates with the file: by its id, unless its name
        // says it is something else; then by its English name; then in other languages.
        let role = |parent: u32, id: u32, name: &str, kind: Option<FolderKind>| -> Option<u32> {
            let kids = || {
                folders
                    .iter()
                    .filter(move |f| f.parent == parent && !f.search)
            };
            let by_id = kids().find(|f| {
                let says = kind_of(&f.name);
                standard && f.nid == id && (says.is_none() || says == kind)
            });
            by_id
                .or_else(|| kids().find(|f| f.name.eq_ignore_ascii_case(name)))
                .or_else(|| kids().find(|f| kind.is_some() && kind_of(&f.name) == kind))
                .map(|f| f.nid)
        };

        // A role by container class, among the subtree's own folders first and the rest
        // of the mailbox second. The English default name breaks ties, then a class that
        // is exactly the role's: Outlook keeps IPF.Contact.* folders of its own beside
        // the real Contacts.
        let by_class = |class: &str, preferred: &str| -> Option<u32> {
            let candidates: Vec<&FolderMeta> = folders
                .iter()
                .filter(|f| !f.search && f.class.starts_with(class))
                .collect();
            candidates
                .iter()
                .find(|f| f.parent == subtree && f.name.starts_with(preferred))
                .or_else(|| {
                    candidates
                        .iter()
                        .find(|f| f.parent == subtree && f.class == class)
                })
                .or_else(|| candidates.iter().find(|f| f.parent == subtree))
                .or_else(|| candidates.first())
                .map(|f| f.nid)
        };
        let search_by_class = |class: &str| -> Option<u32> {
            folders
                .iter()
                .find(|f| f.search && f.class == class)
                .map(|f| f.nid)
        };

        // No id for Drafts: Outlook makes it later, among the user's own folders.
        Ok(Special {
            record_key,
            ost_guid,
            subtree,
            wastebasket: role(
                subtree,
                OST_DELETED,
                "Deleted Items",
                Some(FolderKind::DeletedItems),
            ),
            finder: role(mailbox, OST_FINDER, "Finder", None),
            inbox: role(subtree, OST_INBOX, "Inbox", Some(FolderKind::Inbox)),
            outbox: role(subtree, OST_OUTBOX, "Outbox", Some(FolderKind::Outbox)),
            sentmail: role(subtree, OST_SENT, "Sent Items", Some(FolderKind::SentItems)),
            views: role(mailbox, OST_VIEWS, "Views", None),
            common_views: role(mailbox, OST_COMMON_VIEWS, "Common Views", None),
            drafts: role(subtree, 0, "Drafts", Some(FolderKind::Drafts)),
            appointment: by_class("ipf.appointment", "Calendar"),
            contact: by_class("ipf.contact", "Contacts"),
            journal: by_class("ipf.journal", "Journal"),
            note: by_class("ipf.stickynote", "Notes"),
            task: by_class("ipf.task", "Tasks"),
            reminders: search_by_class("outlook.reminder"),
            item_proc: search_by_class("outlook.itemprocessor"),
            has_receive_table,
        })
    }

    /// An entry id in a PST: four flag bytes, the store's record key, and a node id.
    /// Checked against the fixture Outlook wrote, whose IPM subtree id names node 0x8022.
    pub fn entry(&self, nid: u32) -> Vec<u8> {
        let mut e = vec![0u8; 4];
        e.extend_from_slice(&self.record_key);
        e.extend_from_slice(&nid.to_le_bytes());
        e
    }

    /// True for an entry id that names some other store: this file's record key is not
    /// the GUID in it.
    fn is_foreign(&self, bytes: &[u8]) -> bool {
        bytes.len() >= 24 && bytes[4..20] != self.record_key[..]
    }

    /// True for any binary that carries the OST's own store GUID, whatever the tag.
    fn carries_ost_guid(&self, bytes: &[u8]) -> bool {
        match &self.ost_guid {
            Some(g) => bytes.len() >= 20 && bytes[4..20] == g[..],
            None => false,
        }
    }

    /// Set `tag` to point at `nid`, or remove it when the role was not found.
    fn link(&self, props: &mut RawProps, tag: u16, nid: Option<u32>) -> bool {
        match nid {
            Some(n) => {
                props.insert(tag, (0x0102, Hnid::Heap(self.entry(n))));
                true
            }
            None => {
                props.remove(tag_key(&tag));
                false
            }
        }
    }

    /// The message store as a PST needs it: every property the OST's store had that a
    /// PST can use, the entry ids MS-PST 2.4.3.1 requires and the ones a PST normally
    /// carries, a display name, and a password of 0.
    pub(crate) fn store_props(&self, pst: &mut Pst, store: &Node) -> Result<RawProps, String> {
        let (_, mut props) = raw_props(pst, store.bid_data)?;

        let mut mask = MASK_SUBTREE;
        self.link(&mut props, PID_IPM_SUBTREE, Some(self.subtree));
        if self.link(&mut props, PID_WASTEBASKET, self.wastebasket) {
            mask |= MASK_WASTEBASKET;
        }
        if self.link(&mut props, PID_FINDER, self.finder) {
            mask |= MASK_FINDER;
        }
        if self.link(&mut props, PID_IPM_OUTBOX, self.outbox) {
            mask |= MASK_OUTBOX;
        }
        if self.link(&mut props, PID_IPM_SENTMAIL, self.sentmail) {
            mask |= MASK_SENTMAIL;
        }
        if self.link(&mut props, PID_IPM_VIEWS, self.views) {
            mask |= MASK_VIEWS;
        }
        if self.link(&mut props, PID_IPM_COMMON_VIEWS, self.common_views) {
            mask |= MASK_COMMON_VIEWS;
        }
        if self.has_receive_table && self.inbox.is_some() {
            mask |= MASK_INBOX;
        }
        props.insert(PID_VALID_FOLDER_MASK, (0x0003, Hnid::Inline(mask)));
        // The two links a real PST's store also carries, when their targets exist.
        if props.contains_key(&PID_IPM_DRAFTS) || self.drafts.is_some() {
            self.link(&mut props, PID_IPM_DRAFTS, self.drafts);
        }
        if props.contains_key(&PID_ITEM_PROC_SEARCH) || self.item_proc.is_some() {
            self.link(&mut props, PID_ITEM_PROC_SEARCH, self.item_proc);
        }
        props.insert(PID_PST_PASSWORD, (0x0003, Hnid::Inline(0)));
        props.remove(&PID_OST_JUNK_STRING);
        props.remove(&PID_OST_STORE_LINK);
        // Exchange's own store GUID has no meaning in a PST, and leaving it in is how a
        // reader could be led to believe the file is still a cache of that store.
        props.remove(&PID_OST_STORE_GUID);
        self.drop_foreign(&mut props);

        name_store(&mut props);
        Ok(props)
    }

    /// A folder's properties as a PST needs them, or `None` when nothing in them needs
    /// to change and the node can be copied as it is.
    ///
    /// The root folder and the Inbox get the special-folder links a PST keeps there.
    /// Any folder loses links that name another store.
    pub(crate) fn folder_props(
        &self,
        pst: &mut Pst,
        folder: &Node,
    ) -> Result<Option<RawProps>, String> {
        let is_root = folder.nid == NID_ROOT_FOLDER;
        let is_inbox = Some(folder.nid) == self.inbox;
        let (_, mut props) = raw_props(pst, folder.bid_data)?;
        let before = props.len();
        let had_foreign = props.iter().any(|(id, (_, v))| match v {
            Hnid::Heap(b) => {
                (ENTRY_ID_TAGS.contains(id)
                    || matches!(
                        *id,
                        PID_IPM_DRAFTS
                            | PID_ADDITIONAL_REN_EX
                            | PID_OST_FOLDER_LINK
                            | PID_OST_STORE_LINK
                    ))
                    && self.is_foreign(b)
                    || (*id == PID_ADDITIONAL_REN || *id == PID_FREEBUSY_ENTRYIDS)
                        && self.carries_ost_guid_anywhere(b)
            }
            _ => false,
        });
        if !is_root && !is_inbox && !had_foreign {
            return Ok(None);
        }

        self.drop_foreign(&mut props);
        if is_root || is_inbox {
            self.link(&mut props, PID_IPM_APPOINTMENT, self.appointment);
            self.link(&mut props, PID_IPM_CONTACT, self.contact);
            self.link(&mut props, PID_IPM_JOURNAL, self.journal);
            self.link(&mut props, PID_IPM_NOTE, self.note);
            self.link(&mut props, PID_IPM_TASK, self.task);
            self.link(&mut props, PID_REM_SEARCH, self.reminders);
            self.link(&mut props, PID_IPM_DRAFTS, self.drafts);
        }
        let _ = before;
        Ok(Some(props))
    }

    /// Remove every property whose value is an entry id (or a list of them) that names
    /// a store other than this one. A link that points nowhere makes Outlook search for
    /// the missing store; a missing link makes it create the folder afresh.
    fn drop_foreign(&self, props: &mut RawProps) {
        let doomed: Vec<u16> = props
            .iter()
            .filter(|(id, (ptype, v))| {
                let Hnid::Heap(b) = v else { return false };
                let known = ENTRY_ID_TAGS.contains(id)
                    || matches!(
                        **id,
                        PID_IPM_DRAFTS
                            | PID_ADDITIONAL_REN_EX
                            | PID_OST_FOLDER_LINK
                            | PID_OST_STORE_LINK
                    );
                if known && self.is_foreign(b) {
                    return true;
                }
                if (**id == PID_ADDITIONAL_REN || **id == PID_FREEBUSY_ENTRYIDS)
                    && self.carries_ost_guid_anywhere(b)
                {
                    return true;
                }
                // Named properties and anything else binary that names the OST's store.
                *ptype == 0x0102 && **id >= 0x8000 && self.carries_ost_guid(b)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in doomed {
            props.remove(&id);
        }
    }

    /// A multi-valued binary (`PidTagAdditionalRenEntryIds`) holds the GUID several
    /// times over; any occurrence is enough to condemn it.
    fn carries_ost_guid_anywhere(&self, bytes: &[u8]) -> bool {
        match &self.ost_guid {
            Some(g) => bytes.windows(16).any(|w| w == g.as_slice()),
            None => false,
        }
    }
}

fn tag_key(tag: &u16) -> &u16 {
    tag
}

/// The folder a mailbox's own folders hang off, which Outlook calls the IPM subtree.
///
/// An OST holds two, the mailbox's and an almost always empty one for public folders. The
/// English name of the folder above settles it when it is there, the ids Outlook always
/// uses settle it in any language, and otherwise it is the one with the most under it.
fn find_subtree(folders: &[FolderMeta]) -> Option<u32> {
    let parent: HashMap<u32, u32> = folders.iter().map(|f| (f.nid, f.parent)).collect();
    let name_of = |nid: u32| folders.iter().find(|f| f.nid == nid).map(|f| &f.name);
    // Outlook puts it two below the root, and only there is a link to it any use.
    let placed: Vec<&FolderMeta> = folders
        .iter()
        .filter(|f| !f.search && parent.get(&f.parent) == Some(&NID_ROOT_FOLDER))
        .collect();
    let named = |f: &&&FolderMeta| f.name.eq_ignore_ascii_case("IPM_SUBTREE");
    let below = |f: &FolderMeta| {
        folders
            .iter()
            .filter(|o| o.nid != f.nid && is_under(&parent, o.nid, f.nid))
            .count()
    };
    let fullest = |list: Vec<&&FolderMeta>| -> Option<u32> {
        list.into_iter()
            .map(|f| (below(f), f.nid))
            .filter(|(n, _)| *n > 0)
            // The lowest id on a tie, so the answer never depends on the order read.
            .max_by_key(|(n, nid)| (*n, std::cmp::Reverse(*nid)))
            .map(|(_, nid)| nid)
    };
    placed
        .iter()
        .filter(named)
        .find(|f| name_of(f.parent).is_some_and(|n| n.eq_ignore_ascii_case("Root - Mailbox")))
        .or_else(|| {
            placed
                .iter()
                .find(|f| f.nid == OST_SUBTREE && f.parent == OST_MAILBOX && below(f) > 0)
        })
        .map(|f| f.nid)
        .or_else(|| fullest(placed.iter().filter(named).collect()))
        .or_else(|| fullest(placed.iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_resolve_by_class_and_name_in_the_ost_fixture() {
        let src = "../../fixtures/data/example-2013.ost";
        if !std::path::Path::new(src).exists() {
            return;
        }
        let mut ost = Pst::open(src).unwrap();
        let nodes = ost.nodes();
        let s = Special::resolve(&mut ost, &nodes).expect("the OST's mailbox resolves");
        assert_eq!(s.subtree, 0x2142);
        assert_eq!(s.wastebasket, Some(0x2162));
        assert_eq!(s.finder, Some(0x20E2));
        assert_eq!(s.inbox, Some(0x2182));
        assert_eq!(s.outbox, Some(0x21A2));
        assert_eq!(s.sentmail, Some(0x21C2));
        assert_eq!(s.views, Some(0x2122));
        assert_eq!(s.common_views, Some(0x20C2));
        assert_eq!(s.drafts, Some(0x8062));
        assert_eq!(s.appointment, Some(0x81C2), "Calendar by IPF.Appointment");
        assert_eq!(
            s.contact,
            Some(0x81E2),
            "Contacts by IPF.Contact, not the Contact Search folder"
        );
        assert_eq!(s.journal, Some(0x8202));
        assert_eq!(s.note, Some(0x8222));
        assert_eq!(s.task, Some(0x8242), "Tasks by IPF.Task, not To-Do Search");
        assert_eq!(s.reminders, Some(0x80023));
        assert_eq!(s.item_proc, Some(0x80043));
        assert!(s.ost_guid.is_some(), "the OST names its own store GUID");
        assert!(s.is_foreign(&[0u8; 24]));
        assert!(!s.is_foreign(&s.entry(0x2142)));
    }

    const OST: &str = "../../fixtures/data/example-2013.ost";

    fn fixture(path: &str) -> bool {
        let there = std::path::Path::new(path).exists();
        if !there {
            eprintln!("skipping: run scripts/fetch-fixtures.ps1");
        }
        there
    }

    fn temp(name: &str) -> String {
        let p = std::env::temp_dir().join(format!("ostpst-fix-{}-{name}", std::process::id()));
        p.to_str().unwrap().to_string()
    }

    /// A copy of the 4K OST fixture with folder names swapped for others of the same
    /// length, block checksums recomputed. Stands in for an OST written by an Outlook in
    /// another language: the same file, only the names are not English.
    fn renamed_ost(to: &str, names: &[(&str, &str)]) {
        let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let swap = |data: &mut [u8], old: &[u8], new: &[u8]| -> usize {
            let mut hits = 0;
            for i in 0..(data.len() + 1).saturating_sub(old.len()) {
                if data[i..i + old.len()] == *old {
                    data[i..i + old.len()].copy_from_slice(new);
                    hits += 1;
                }
            }
            hits
        };
        std::fs::copy(OST, to).unwrap();
        for (old, new) in names {
            let (old_b, new_b) = (utf16(old), utf16(new));
            assert_eq!(old_b.len(), new_b.len(), "{old} and {new} differ in length");
            let mut file = std::fs::read(to).unwrap();
            let mut hits = 0;
            for b in Pst::open(to).unwrap().blocks() {
                let (at, cb) = (b.ib as usize, b.cb as usize);
                let t = at + (cb + 24).div_ceil(512) * 512 - 24;
                let inflated = u16::from_le_bytes([file[t + 18], file[t + 19]]) as usize;
                let packed = inflated != cb;
                let mut data = file[at..at + cb].to_vec();
                if packed {
                    data = miniz_oxide::inflate::decompress_to_vec_zlib(&data).unwrap();
                }
                let found = swap(&mut data, &old_b, &new_b);
                if found == 0 {
                    continue;
                }
                hits += found;
                if packed {
                    data = miniz_oxide::deflate::compress_to_vec_zlib(&data, 10);
                }
                let len = data.len();
                assert_eq!((len + 24).div_ceil(512), (cb + 24).div_ceil(512), "{new}");
                file[at..t].fill(0);
                file[at..at + len].copy_from_slice(&data);
                file[t..t + 2].copy_from_slice(&(len as u16).to_le_bytes());
                file[t + 4..t + 8].copy_from_slice(&crate::ndb::crc32(&data).to_le_bytes());
                // The packed length is in the block index as well, under a checksum, and
                // the file holds superseded copies of index pages beside the live one.
                let entry = [b.bid.to_le_bytes(), b.ib.to_le_bytes()].concat();
                let at: Vec<usize> = (0..file.len() - 16)
                    .step_by(8)
                    .filter(|i| file[*i..*i + 16] == entry[..])
                    .collect();
                for e in at {
                    file[e + 16..e + 18].copy_from_slice(&(len as u16).to_le_bytes());
                    let page = e / 4096 * 4096;
                    let crc = crate::ndb::crc32(&file[page..page + 4072]);
                    file[page + 4076..page + 4080].copy_from_slice(&crc.to_le_bytes());
                }
            }
            assert!(hits > 0, "{old} is not in the fixture");
            std::fs::write(to, &file).unwrap();
        }
    }

    /// What version 0.1.3 wrote when it could not find the mailbox: every node converted,
    /// the OST's message store and folders copied as they were.
    fn converted_the_old_way(to: &str) {
        let mut ost = Pst::open(OST).unwrap();
        let nodes = ost.nodes();
        crate::convert::convert_as(
            &mut ost,
            &nodes,
            to,
            StoreFix::Copy,
            Vec::new(),
            &mut crate::silent(),
        )
        .unwrap();
        let mut pst = Pst::open(to).unwrap();
        let nodes = pst.nodes();
        let was = StoreCheck::read(&mut pst, &nodes).unwrap();
        assert!(was.placeholder_password() && was.is_ost_store());
        assert_eq!(was.subtree, None);
    }

    /// Rebuild `from` the way a job does, and read the store of the result.
    fn rebuilt(from: &str, to: &str) -> (crate::repair::Rebuilt, StoreCheck, Pst) {
        let mut pst = Pst::open(from).unwrap();
        let (nodes, blocks) = (pst.nodes(), pst.blocks());
        let r =
            crate::repair::rebuild(&mut pst, &nodes, &blocks, to, &mut crate::silent()).unwrap();
        let mut out = Pst::open(to).unwrap();
        assert!(!out.is_ost, "the output says it is a PST");
        let damage: Vec<_> = out
            .warnings
            .iter()
            .filter(|w| !w.contains("allocation map"))
            .collect();
        assert!(damage.is_empty(), "{damage:?}");
        let after = out.nodes();
        assert_eq!(after.len(), nodes.len(), "a node went missing");
        let check = StoreCheck::read(&mut out, &after).unwrap();
        (r, check, out)
    }

    fn assert_outlook_ready(c: &StoreCheck) {
        assert_eq!(c.password, 0, "Outlook would ask for a password");
        assert_eq!(c.subtree, Some(0x2142), "the mailbox");
        assert_eq!(c.wastebasket, Some(0x2162), "Deleted Items");
        assert_eq!(c.finder, Some(0x20E2), "Finder");
        assert!(!c.is_ost_store());
    }

    /// GitHub issue #1: Outlook asked for a password on a converted PST. An Outlook in
    /// another language names the mailbox root in that language, the old lookup wanted
    /// the English name, and the store went across unchanged with the OST's -1 in it.
    #[test]
    fn an_ost_from_an_outlook_in_another_language_converts_without_a_password() {
        if !fixture(OST) {
            return;
        }
        let (src, out) = (temp("it.ost"), temp("it.pst"));
        renamed_ost(
            &src,
            &[
                ("Root - Mailbox", "Radice - Posta"),
                ("Finder", "Trova."),
                ("Common Views", "Viste comuni"),
                ("Deleted Items", "Posta cestino"),
                ("Sent Items", "Posta-inv."),
                ("Outbox", "Uscita"),
                ("Inbox", "Entra"),
            ],
        );
        let mut ost = Pst::open(&src).unwrap();
        assert!(ost.warnings.is_empty(), "{:?}", ost.warnings);
        let nodes = ost.nodes();
        let root = nodes.iter().find(|n| n.nid == 0x20A2).unwrap();
        assert_eq!(
            read_node_pc(&mut ost, root).unwrap().str(PID_DISPLAY_NAME),
            Some("Radice - Posta"),
            "the folder itself was renamed"
        );
        let s = Special::resolve(&mut ost, &nodes).unwrap();
        assert_eq!(
            (s.inbox, s.outbox, s.sentmail, s.views, s.common_views),
            (
                Some(0x2182),
                Some(0x21A2),
                Some(0x21C2),
                Some(0x2122),
                Some(0x20C2)
            )
        );
        let (r, check, _) = rebuilt(&src, &out);
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        assert_outlook_ready(&check);
        let _ = (std::fs::remove_file(src), std::fs::remove_file(out));
    }

    /// The way out for a PST that version 0.1.3 already wrote: repairing it fixes the
    /// store, so a 20 GB conversion does not have to be found and run again.
    #[test]
    fn repairing_a_pst_converted_the_old_way_removes_the_phantom_password() {
        if !fixture(OST) {
            return;
        }
        let (old, out) = (temp("old.pst"), temp("old-repaired.pst"));
        converted_the_old_way(&old);
        let (r, check, mut pst) = rebuilt(&old, &out);
        assert!(r.converted && r.problems.is_empty(), "{:?}", r.problems);
        assert_outlook_ready(&check);
        // The mail came through: the same three messages, each readable.
        let messages: Vec<Node> = pst
            .nodes()
            .into_iter()
            .filter(|n| n.nid_type() == 4)
            .collect();
        assert_eq!(messages.len(), 3);
        for m in &messages {
            read_node_pc(&mut pst, m).unwrap();
        }
        let _ = (std::fs::remove_file(old), std::fs::remove_file(out));
    }

    /// An OST from Outlook 2003 to 2010 is laid out like a PST, and used to be copied
    /// block for block with only the header changed: the store kept the placeholder in
    /// every language, English included.
    #[test]
    fn an_older_small_page_ost_gets_a_pst_store_too() {
        if !fixture(OST) {
            return;
        }
        let (old, out) = (temp("2010.ost"), temp("2010.pst"));
        converted_the_old_way(&old);
        let mut file = std::fs::read(&old).unwrap();
        file[8..10].copy_from_slice(b"SO");
        let partial = crate::ndb::crc32(&file[8..8 + 471]);
        file[4..8].copy_from_slice(&partial.to_le_bytes());
        let full = crate::ndb::crc32(&file[8..8 + 516]);
        file[524..528].copy_from_slice(&full.to_le_bytes());
        std::fs::write(&old, &file).unwrap();
        let ost = Pst::open(&old).unwrap();
        assert!(ost.is_ost && ost.is_small_page());
        let (r, check, _) = rebuilt(&old, &out);
        assert!(r.converted && r.problems.is_empty(), "{:?}", r.problems);
        assert_outlook_ready(&check);
        let _ = (std::fs::remove_file(old), std::fs::remove_file(out));
    }

    /// Set the password on a small-page PST with plain blocks, in place.
    fn set_password(path: &str, value: u32) {
        let mut pst = Pst::open(path).unwrap();
        let store = pst.nodes().into_iter().find(|n| n.nid == 0x21).unwrap();
        let b = pst
            .blocks()
            .into_iter()
            .find(|b| b.bid & !1 == store.bid_data & !1)
            .unwrap();
        drop(pst);
        let mut file = std::fs::read(path).unwrap();
        let (at, cb) = (b.ib as usize, b.cb as usize);
        let i = file[at..at + cb]
            .windows(4)
            .position(|w| w == [0xFF, 0x67, 0x03, 0x00])
            .unwrap();
        file[at + i + 4..at + i + 8].copy_from_slice(&value.to_le_bytes());
        let t = at + (cb + 16).div_ceil(64) * 64 - 16;
        let crc = crate::ndb::crc32(&file[at..at + cb]);
        file[t + 4..t + 8].copy_from_slice(&crc.to_le_bytes());
        std::fs::write(path, &file).unwrap();
    }

    /// Once Outlook has used such a file its links are its own and lead to the mail; only
    /// the placeholder is wrong, so only the placeholder changes.
    #[test]
    fn a_store_with_working_links_only_loses_the_placeholder() {
        if !fixture(OST) {
            return;
        }
        let (src, out) = (temp("used.pst"), temp("used-repaired.pst"));
        rebuilt(OST, &src);
        set_password(&src, OST_PASSWORD);
        let mut pst = Pst::open(&src).unwrap();
        let nodes = pst.nodes();
        assert!(matches!(
            plan(&mut pst, &nodes, &mut Vec::new()),
            StoreFix::ClearPassword
        ));
        drop(pst);
        let (r, check, _) = rebuilt(&src, &out);
        assert_eq!(r.rewritten, vec![0x21], "nothing but the store is touched");
        assert_outlook_ready(&check);
        let _ = (std::fs::remove_file(src), std::fs::remove_file(out));
    }

    /// A password somebody did set is theirs and stays. Only the one value every OST
    /// carries is ever cleared.
    #[test]
    fn a_real_password_is_kept() {
        for src in [
            "../../fixtures/data/passworded.pst",
            "../../fixtures/data/dist-list.pst",
        ] {
            if !fixture(src) {
                return;
            }
            let mut pst = Pst::open(src).unwrap();
            let nodes = pst.nodes();
            let before = StoreCheck::read(&mut pst, &nodes).unwrap();
            assert!(!before.is_ost_store(), "Outlook wrote this one");
            assert!(before.subtree.is_some() && before.wastebasket.is_some());
            let out = temp("password.pst");
            let (r, after, _) = rebuilt(src, &out);
            assert!(!r.converted, "a PST's blocks are copied");
            assert_eq!(after.password, before.password);
            assert_eq!(after.subtree, before.subtree);
            let _ = std::fs::remove_file(out);
        }
    }

    fn folder(nid: u32, parent: u32, name: &str, class: &str) -> FolderMeta {
        FolderMeta {
            nid,
            parent,
            search: false,
            name: name.into(),
            class: class.into(),
        }
    }

    /// Ids Outlook is not known to use, German names, and a public store that is not
    /// empty: the fuller subtree is the mailbox, and the names say the rest.
    #[test]
    fn an_unfamiliar_layout_resolves_by_shape_and_by_localised_names() {
        let folders = [
            folder(0x3002, NID_ROOT_FOLDER, "Stamm - Öffentlich", ""),
            folder(0x3022, 0x3002, "IPM_SUBTREE", ""),
            folder(0x3042, 0x3022, "Favoriten", ""),
            folder(0x3102, NID_ROOT_FOLDER, "Stamm - Postfach", ""),
            folder(0x3122, 0x3102, "IPM_SUBTREE", ""),
            folder(0x3142, 0x3122, "Posteingang", "ipf.note"),
            folder(0x3162, 0x3122, "Gelöschte Elemente", "ipf.note"),
            folder(0x3182, 0x3122, "Entwürfe", "ipf.note"),
            folder(
                0x31A2,
                0x3122,
                "Skypekontakte",
                "ipf.contact.moc.imcontactlist",
            ),
            folder(0x31C2, 0x3122, "Kontakte", "ipf.contact"),
            folder(0x31E2, 0x3102, "Finder", ""),
        ];
        let s = Special::assign(vec![1; 16], None, &folders, true).unwrap();
        assert_eq!(s.subtree, 0x3122);
        assert_eq!(s.inbox, Some(0x3142));
        assert_eq!(s.wastebasket, Some(0x3162));
        assert_eq!(s.drafts, Some(0x3182));
        assert_eq!(
            s.contact,
            Some(0x31C2),
            "the real Contacts, not Outlook's list"
        );
        assert_eq!(s.finder, Some(0x31E2));
        assert_eq!(s.sentmail, None);
    }

    /// Outlook can be told to empty Deleted Items on exit, so a folder is linked as that
    /// only on evidence. Neither the lowest id nor an id whose name says otherwise will do.
    #[test]
    fn deleted_items_is_never_a_guess() {
        let odd = [
            folder(0x3102, NID_ROOT_FOLDER, "Juur", ""),
            folder(0x3122, 0x3102, "IPM_SUBTREE", ""),
            folder(0x3142, 0x3122, "Sissetulevad", "ipf.note"),
        ];
        let s = Special::assign(vec![1; 16], None, &odd, true).unwrap();
        assert_eq!((s.subtree, s.wastebasket), (0x3122, None));

        let shuffled = [
            folder(OST_MAILBOX, NID_ROOT_FOLDER, "Stamm - Postfach", ""),
            folder(OST_SUBTREE, OST_MAILBOX, "IPM_SUBTREE", ""),
            folder(OST_DELETED, OST_SUBTREE, "Posteingang", "ipf.note"),
            folder(0x8022, OST_SUBTREE, "Gelöschte Elemente", "ipf.note"),
        ];
        let s = Special::assign(vec![1; 16], None, &shuffled, true).unwrap();
        assert_eq!(s.inbox, Some(OST_DELETED));
        assert_eq!(s.wastebasket, Some(0x8022));
    }

    /// Folders that are each other's parents must not hang the search for the mailbox.
    #[test]
    fn a_loop_of_parents_ends() {
        let looped = [
            folder(0x3002, 0x3022, "a", ""),
            folder(0x3022, 0x3002, "b", ""),
        ];
        assert!(Special::assign(vec![1; 16], None, &looped, false).is_err());
    }
}
