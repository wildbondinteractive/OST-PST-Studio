# Outlook compatibility

What has been established about files this engine writes, and how. A file that this
engine can reopen is not thereby a file Outlook will open; the two are reported
separately everywhere in the application.

## Levels of evidence

1. **Completed**: the writer finished and the file was moved into place.
2. **Validated by this engine**: the output was reopened from its own header and index,
   every folder and every message was read back, node, folder and message counts match
   the source net of anything the writer reported dropping, and no structural warning
   was raised. Every checksum in the file was computed over bytes the writer laid down,
   so a single warning here means a writer bug.
3. **Verified by libpff**: `tests/libpff_compare.py` reads the source and the output with
   libpff (the reference implementation most other PST tools wrap, which shares no code
   with this engine) and compares folders, messages and every property, id for id.
4. **Opened in Outlook**: a person attached the file to a classic Outlook profile and
   Outlook read it without asking for the Inbox Repair Tool. This is the only level that
   is a statement about Outlook, and it is recorded here only when it has been done.

## Findings from opening files in Outlook

**2026-10-14, Outlook classic (Microsoft 365), converted `example-2013.ost`, first
build.** The store attached, but the folder pane sat spinning and never loaded. Cause
found afterwards by comparing the file with a PST Outlook wrote: every entry id on the
OST's store and folders (`PidTagIpmAppointmentEntryId`, `PidTagAdditionalRenEntryIds`,
the Drafts, Outbox and Sent Items links, and more) still named the Exchange store's GUID,
which the PST provider cannot resolve. The converter now re-points those links at the
new file's own folders by container class and name, removes the ones that cannot be
resolved, and fills in the full `PidTagValidFolderMask` (`crates/ostpst-core/src/ostfix.rs`).
Whether that is the whole story has not been confirmed in Outlook yet; it was the only
structural difference found between the converted file and a native PST at the store
and folder level.

Lesson for the check itself: a store that Outlook cannot finish loading stays attached
to the profile until it is removed, and the profile spins at every start. The check now
insists on a throwaway profile (`OUTLOOK.EXE /pim OSTPST-Test`).

**2026-10-14, later the same day, classic Outlook (Microsoft 365, the installed
Office16 build), throwaway profile `OSTPST-Test`, driven through COM from a background
job (`scripts/outlook-check.ps1`).** Three files, each attached with
`Namespace.AddStoreEx`, walked folder by folder, special folders resolved with
`Store.GetDefaultFolder`, first Inbox message read, then detached:

| File | Outlook |
|---|---|
| C: `dist-list.pst` repaired to a new PST, allocation maps written | Attached in under a second. 12 folders listed, Calendar 1 item, Contacts 2 items. No SCANPST prompt. |
| A: `example-2013.ost` converted with re-pointed links, allocation maps written | Attached in under a second. 24 folders, Inbox 2 items, Sent Items 1. Default Inbox, Calendar, Contacts, Tasks, Notes and Journal all resolve to the OST's own "(This computer only)" folders. First message's subject, sender and body read correctly. No SCANPST prompt. |
| B: the same conversion with the maps marked invalid (`--no-maps`) | Refused at once: "The Outlook data file (.pst) failed to load for this session." Outlook did not offer to repair it. |

So the two things this project added on top of pstfree are each load-bearing in
Outlook: without valid allocation maps the file is refused outright, and without the
re-pointed store and folder links the folder never finishes loading.

**2026-12, two reports from users (GitHub issues 1 and 2).** Not observed here in Outlook;
the causes below come from the files and the code.

- *Outlook asks for a password on a converted PST.* An OST's message store carries
  `PidTagPstPassword = -1`. The converter cleared it only after finding the mailbox by the
  English names `Root - Mailbox` and `Finder`; otherwise it copied the store as it was, and
  it always did so for a pre-2013 OST. Reproduced by renaming those folders in
  `example-2013.ost`: the output kept the -1. Since 0.1.4 the mailbox is found by the
  folder ids Outlook gives every OST (the same in the public IMAP fixture and a real
  Exchange OST), with names and the shape of the tree as fallbacks, and the placeholder is
  cleared whether or not that succeeds. The reporters did not state their Outlook language
  or version, so that this was their trigger is likely, not confirmed.
- *A 51.8 GB PST shown as Healthy that Outlook wants repaired.* Opening a file never read
  the messages, so the label promised too much. The file is also over Outlook's default
  50 GB limit. Which of the two, or something else, Outlook objected to is not known.

## Current standing (2026-10-14)

| Output | Engine validation | libpff | Outlook |
|---|---|---|---|
| `example-2013.ost` converted to PST, maps written, first build | Passed, 11 checks | Identical: 46 folders, 3 messages, 202 properties | Attached; folder never loaded (see findings) |
| `example-2013.ost` converted with re-pointed links, maps written | Passed, 11 checks | Identical | **Opened directly**, folders and messages readable, special folders resolve |
| `dist-list.pst` repaired to a new PST, maps written | Passed | Identical: 24 folders, 4 messages, 287 properties | **Opened directly**, all folders and item counts correct |
| `example-2013.ost` converted, maps marked invalid | Passed with warning | Identical | Refused: "failed to load for this session" |
| `dist-list.pst` with both B-tree roots zeroed, salvaged and repaired | Passed (upstream test) | libpff reads all 4 messages (upstream bake-off) | Not yet opened |

Upstream pstfree reports one real-world data point: a user converted a customer OST,
Outlook asked for SCANPST because the allocation maps were marked invalid, and opened the
file after SCANPST and after the message-store fixes that are now part of this engine.
This engine additionally writes valid AMap, PMap, FMap, FPMap and DList pages and marks
the header `VALID_AMAP2`, which removes the documented reason for the SCANPST prompt.
Observed on 2026-10-14: with the maps written Outlook opens the file directly; with them
marked invalid it refuses the file outright.

## How to check in Outlook

Classic Outlook is required (new Outlook does not mount PST files). The script
`scripts/outlook-check.ps1` copies the PST, attaches the copy to the running Outlook
profile with `Namespace.AddStoreEx`, walks and counts every folder, and detaches it. It
prompts before each step. It is never run by the tests or by the application, because
attaching a store changes the Outlook profile for the duration of the check.

Record the outcome in the table above, including the Outlook build number and whether
SCANPST was requested.

## What the writer does for Outlook specifically

- Message store rebuilt for OST input: `PidTagIpmSubTreeEntryId`, wastebasket and finder
  entry ids pointing at the mailbox's top folder (`IPM_SUBTREE`), its Deleted Items and
  `Finder`, whatever language they are named in; `PidTagValidFolderMask`;
  `PidTagPstPassword = 0`; a display name.
- Unicode 512-byte-page layout, `wVer = 23`, `wVerClient = 19`, `NDB_CRYPT_NONE` for
  converted output (blocks written plain); a repaired PST keeps its source encoding.
- Fresh NBT and BBT B-trees, every block trailer re-signed for its new offset.
- Allocation maps: see `crates/ostpst-core/src/amap.rs` for the derivation of FMap and
  FPMap placement, which the specification only draws.
- OST sync-state nodes (types 0x14 to 0x19) are carried across unchanged, as upstream
  does. They have not been shown to do harm; they have not been shown to be harmless
  in Outlook either.

## Known gaps

- No file over 125 MB written by Outlook has been examined, so FMap recurrence is
  derived, not observed. Outlook 2007 SP2 and later do not read FMaps.
- The `.msg` export has never been opened in Outlook (upstream had no Outlook; this
  project has not run the manual check yet).
- WIP-encrypted files (`bCryptMethod = 0x10`) are not supported and are reported as an
  unknown encoding.
