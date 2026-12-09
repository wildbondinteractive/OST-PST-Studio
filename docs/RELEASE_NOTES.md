# OST/PST Studio 0.1.4

Fixes the password Outlook asked for on some converted files, and makes it clear whether
a file is really sound. Both come from reports by users. Thank you.

## If Outlook asks for a password on a PST you converted

There was never a password, and leaving it empty does not work. An OST carries a
placeholder where a PST keeps its password. Earlier versions could leave it in the new
file when the OST came from an Outlook in a language other than English, or from Outlook
2010 or earlier, and Outlook took it for a real one.

**To fix a file you already have:** open Repair & Recovery, choose "Repair to a new PST",
and pick the PST that asks for a password. The new copy opens without one. Converting the
OST again works too.

## Fixed

- **Converted PSTs no longer ask for a password** nobody set. The mailbox is now found in
  an OST from any language version of Outlook, and the placeholder is removed in every
  case ([issue 1](https://github.com/wildbondinteractive/OST-PST-Studio/issues/1)).
- **Older OSTs** (Outlook 2003 to 2010) now get the folder links Outlook needs, as newer
  ones already did.
- **"Repair to a new PST"** also repairs PSTs that still carry parts of the OST they were
  converted from. A password somebody really set is kept.
- **"Healthy" said more than had been checked**
  ([issue 2](https://github.com/wildbondinteractive/OST-PST-Studio/issues/2)). Opening a
  file checks its header, index and folders, not the messages. The label is now "Quick
  check passed".
- A PST marked as not closed cleanly, which Outlook refuses, was shown as healthy. It now
  says "Outlook may refuse", and why.

## Improved

- **Verify a file** gives a plain answer first: whether damage was found, whether Outlook
  is likely to object, and what to do next. It now also reads every message and checks
  the allocation maps Outlook relies on.
- **Files over 50 GB** are pointed out. That is Outlook's default limit, and it may refuse
  a larger file that is otherwise sound.
- Conversion reports have a new check, "Outlook message store": no unexpected password,
  and working links to the mailbox.
- A repair that has to leave out damaged messages says how many, and what to do if Outlook
  objects.
- Default folders such as Inbox and Sent Items get their icons in more languages.
- Security updates for the libraries behind the update check and the HTML preview.

## If Outlook wants to repair a file that opens here

OST/PST Studio is made to read files Outlook refuses, so both can be true. Use "Verify a
file" for a full check, then "Repair to a new PST" and open the copy in Outlook. Step by
step: [Troubleshooting](https://github.com/wildbondinteractive/OST-PST-Studio/blob/main/docs/TROUBLESHOOTING.md).

## Updating

From 0.1.3 the update arrives in the application (Settings, Software updates). From 0.1.2
or earlier, run the new setup program or MSI over your installation. The portable
executable and the command-line tool are replaced by hand. Settings and history are kept.

## Known limits

- The fixes are tested on public sample files, including one altered to look like an OST
  from another language. The people who reported the password have not confirmed the fix
  on their own files yet.
- "No damage found" is this program's verdict. Only opening a file in Outlook shows what
  Outlook thinks of it.
- Exporting a selection to a new PST, PST splitting and PDF export are not in this
  release.

## Code signing policy

The installers, the desktop executable and the command-line tool are signed with
Microsoft Azure Artifact Signing (Public Trust, Authenticode, SHA-256, timestamped). The
publisher shown by Windows is Jacob Adlon, the project's maintainer; Wildbond
Interactive is the project's name, not the certificate holder. In-app updates carry an
additional signature that the application checks before installing.

A valid signature does not by itself prevent Microsoft SmartScreen warnings while a
publisher is still building reputation.

To check a download: in PowerShell, `Get-AuthenticodeSignature <file>` must report
`Valid`, and `Get-FileHash <file> -Algorithm SHA256` must match the list below. Full
policy: [Code signing policy](https://github.com/wildbondinteractive/OST-PST-Studio/blob/main/docs/CODE_SIGNING_POLICY.md).

## Privacy and requirements

Mailboxes never leave your computer, and there is no telemetry. The update check is the
application's only network access of its own and can be turned off
([privacy policy](https://github.com/wildbondinteractive/OST-PST-Studio/blob/main/docs/PRIVACY_POLICY.md)).

Windows 10 or 11, 64-bit. The WebView2 runtime (included in current Windows; the
installer fetches it if missing). The command-line tool has no dependencies.
