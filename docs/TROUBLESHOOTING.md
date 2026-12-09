# Troubleshooting

Answers to what people have run into, and what to do about it. The names in **bold** are
the ones you see in the application. Nothing here changes your original file: conversion
and repair always write a new one.

## Outlook asks for a password on a PST I converted

Nobody set a password, and you have not missed a step. Leaving the box empty does not
work either.

Every OST carries a placeholder value in the place where a PST keeps the checksum of its
password. A converter has to clear it. Versions before 0.1.4 did that only when they
recognised the mailbox by its English name, so the placeholder could be left in the file
when the OST came from:

- an Outlook running in a language other than English, or
- Outlook 2010 or earlier, in any language.

Outlook then takes the placeholder for a real password.

**What to do**

1. Update to 0.1.4 or later (Settings, Software updates, or the
   [Releases page](https://github.com/wildbondinteractive/OST-PST-Studio/releases)).
2. Then either:
   - convert the OST again, or
   - if you no longer have the OST, or it is very large: open **Repair & Recovery**,
     **Repair to a new PST**, and choose the PST that asks for a password. The new copy
     has the placeholder removed and the folder links Outlook needs.
3. Open the new PST in Outlook.

You do not need a password recovery tool. If a PST has a password that somebody really
did set, OST/PST Studio keeps it: only the one value every OST carries is removed.

If 0.1.4 still gives you a file that asks for a password, please
[open an issue](#reporting-a-problem). The line **Outlook message store** in the
conversion report is the one that matters.

## Outlook says the file needs to be repaired, but OST/PST Studio opens it fine

Both can be true. OST/PST Studio is a recovery tool: it reads files Outlook refuses, and
that is the point of it. Up to 0.1.3 it also showed **Healthy** for a file it had only
opened, which said more than it had checked. From 0.1.4 the label means exactly this:

| Label | What it tells you |
|---|---|
| **Quick check passed** | The header, index and folders are in order. The messages have not been read, and Outlook has not been asked. |
| **Outlook may refuse** | The file reads here, but something about it is known to stop Outlook. Click the label to see what. |
| **Damaged** | Problems were found while opening it. |
| **Recovered** | The file's own index was unusable, and the contents were recovered without it. |
| **Critical** | Something essential is missing. Export the mail. |

**To find out whether a PST is really sound**

1. Open **Repair & Recovery**, **Verify a file**, and choose the PST. This reads the whole
   file: every block against its checksum, the folder tables, the allocation maps and
   every message. Allow time for it on a large mailbox.
2. Read the verdict at the top of the result. It says whether damage was found, whether
   Outlook is likely to object, and what to do next.

"The contents are intact, but a folder list is out of step" means nothing is lost. Outlook
keeps a separate list for every folder, and one of them misses an item or names one that
is gone. The file can be used as it is. If something you can see here does not show up in
Outlook, run SCANPST (step 3 below) over a copy: it rebuilds those lists.

**To get a file Outlook will open**

1. Use **Repair to a new PST**. It writes a new file from everything that can be read,
   with a fresh index and allocation maps. Keep the original until you have checked the
   copy.
2. Open the new PST in Outlook.
3. If Outlook still objects, make a copy of the new PST and run Microsoft's Inbox Repair
   Tool over the copy. It comes with classic Outlook, usually as
   `C:\Program Files\Microsoft Office\root\Office16\SCANPST.EXE`.
4. If you only need the mail, open the file here and use **Export Mailbox** (EML, MSG,
   MBOX and others). That works whatever Outlook thinks of the file.

"No damage found" is this program's verdict, not Outlook's. Outlook runs checks of its
own, and the only way to know its answer is to open the file in it.

## The PST is larger than 50 GB

Outlook 2010 and later limit a PST to 50 GB unless the limit has been changed
([Microsoft's description](https://learn.microsoft.com/en-us/microsoft-365-apps/outlook/data-files/configure-size-limit-outlook-data-files)).
Once a file is over its limit Outlook adds nothing more to it, and it may refuse to open
or repair it however sound the file is. From 0.1.4 the application points this out.

- **Repair to a new PST** leaves unused space behind, so the copy can come out smaller.
- An OST is compressed and a PST is not, so a converted PST can be much larger than the
  OST it came from. A 30 GB OST can end up over the limit.
- If the file is still too large, export the folders you need, or ask whoever manages
  Outlook about the `MaxLargeFileSize` setting. Splitting a PST is not in OST/PST Studio
  yet.

## Outlook shows an empty mailbox

Look in the conversion report for a line that starts "The folder links Outlook needs
could not be built". The mail is in the file, but Outlook cannot find the top folder. Run
SCANPST (above) over a copy of the PST, or open the PST here and export.

If the report has no such line, please open an issue.

## Reporting a problem

[Open an issue](https://github.com/wildbondinteractive/OST-PST-Studio/issues) and include:

- the OST/PST Studio version (Settings, About),
- your Outlook version and build (File, Office Account, About Outlook) and its language,
- what Outlook said, word for word or as a screenshot,
- the job report: **Activity & Reports**, open the job, **Save report as** TXT.

**Never attach a mailbox.** It is not needed, and issues are public. The report holds no
mail, but it does hold file paths, which often contain a name or an email address. Read
it through and remove those first.
