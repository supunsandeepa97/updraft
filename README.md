# Updraft

**A free, open-source Skydive alternative for Windows 10 and 11.** Press
Ctrl+Space and type what you want, or Ctrl+Shift+Space and say it. Updraft
clicks, types and scrolls in your apps. It is one 5.4 MB tray app with no
installer, and it runs on your own free Google Gemini API key.

![Updraft pressing calculator keys from a typed request](docs/demo.gif)

[Download updraft.exe](../../releases/latest) ·
[Website](https://updraft.sandeepagroup.us.ci) ·
[Guides](https://updraft.sandeepagroup.us.ci/guides/) ·
[How it compares](https://updraft.sandeepagroup.us.ci/alternatives/)

- It asks before it sends, deletes, pays or overwrites. Press Esc twice to stop everything.
- Dry-run shows what it would do and changes nothing. Guide points at the control and you click it yourself. Drive uses the real mouse and keyboard.
- It reads the Windows UI Automation tree, so it clicks by element, not by guessing pixels.
- There is no account and no Updraft server. Your key stays in Windows Credential Manager.
- It is AI and it can make mistakes. Try it on something low stakes first.

Windows 10 and 11 only. The free Gemini tier has per-minute rate limits.

Updraft is an independent project. It is not affiliated with OpenAI; Skydive
is OpenAI's product. Skydive is the more mature tool and comes with some paid
ChatGPT plans. Updraft is the free, open-source option that runs on your own
Gemini key.

## Get it

1. Download `updraft.exe` from the [latest release](../../releases/latest).
2. Check the download against the SHA-256 shown on the release page.
   In PowerShell: `Get-FileHash .\updraft.exe -Algorithm SHA256`
3. Run it. Updraft appears in the tray (the small arrows by the clock).

Windows may show a SmartScreen warning because the file is new and unsigned.
You can build it yourself instead (see below).

## Set up your Gemini key

Updraft needs a Gemini API key. It is free to create.

1. Go to https://aistudio.google.com/apikey and create a key.
2. Right-click the Updraft tray icon and choose the option to enter your key.
3. Paste the key. Updraft stores it in Windows Credential Manager, not in a file.

Free keys have Google's own rate limits. Updraft does not remove them. When you
reach a limit, wait or use a key with billing turned on.

## Privacy

- There is no Updraft server. We do not run one and we never see your data.
- Screen images, audio and text go straight from your PC to Google's Gemini API.
- Your API key stays on your PC, in Windows Credential Manager.
- Logs and memory that Updraft writes stay on your PC.
- Google handles what it receives under its own terms. On the free tier Google
  may use data to improve its products. Check Google's Gemini API terms before
  you use Updraft with anything private.
- Updraft has no analytics and no crash reporting.

You can read every network call in the source. Updraft talks to two services:
Google's Gemini API, and GitHub's public releases API for the update check
(see Updates). The update check sends only a fixed User-Agent and no personal
data.

## Safety

Updraft can click and type on your behalf, so it has rules built in. A safety
gate blocks dangerous commands and secret entry, and risky actions ask first.
You are still responsible for what you ask it to do. Do not point it at
anything you cannot undo.

## Build it yourself

You need Windows 10 or 11 and the Rust toolchain (https://rustup.rs).

```powershell
git clone https://github.com/supunsandeepa97/updraft.git
cd updraft
cargo build --release --locked -p updraft
```

The program is `target\release\updraft.exe`.

Run the tests with `cargo test --locked -p updraft`.

The repo also has `updraft\build.sh`, which builds with the Rust GNU toolchain
(no Visual Studio needed) through Git Bash.

## Updates

The app can check this repo's releases for a newer version. It only tells you
and links to the release page. It never installs anything by itself.

## Credits

Built on Freefall by walidboulanouar (MIT). Freefall's Windows client, safety gate and command grammar are the base
of this app. See `LICENSE` and `NOTICE`.

## Licence

MIT. See `LICENSE`.
