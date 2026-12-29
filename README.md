<div align="center">

<img src="crates/coshell-app/assets/png/coshell-256.png" width="96" alt="CoShell">

# CoShell

**The SSH terminal you share with an AI**

Server connections, port tunnels, SSH keys, and an AI that looks at the screen with you
and explains it like a colleague at the next desk. All in one terminal.

**English** · [한국어](README.ko.md)

[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-2024-orange)
![Platforms](https://img.shields.io/badge/macOS%20(Apple%20Silicon)%20·%20Windows%20·%20Linux-lightgrey)

</div>

![CoShell: the AI checks a production server itself and explains the cause](docs/images/en/hero.png)

> Ask "why won't nginx start?" and the AI types the commands to check it into **the terminal you are looking at**,
> reads what comes back, then tells you the cause and the fix. You choose how much it may run by itself in the status bar.

---

## Why CoShell

Most terminal work is a loop of **check → interpret → act**. Until now that meant searching for a command, pasting it in,
then copying the output back into an AI chat. CoShell removes the round trip.

- **An AI that sees what you see.** It runs the checks itself, in your terminal, where you can watch.
- **Terminal and conversation in one flow.** Press `#` at an empty prompt and the input becomes a chat. Questions and answers stack up between the terminal's command blocks in the order they happened. There is no separate chat window to keep open.
- **Manage servers in plain words.** "show the files", "disk space" or "nginx status" is enough. It gets on with it instead of asking back.
- **Defaults that prevent accidents.** Production servers, dangerous commands and secrets each have their own protection.
- **Scattered tools in one place.** Server list, jump hosts, port tunnels and SSH keys are all managed in the app.

## Features

### <img src="crates/coshell-app/assets/features/ai-spark.svg" width="20"> An AI that works alongside you

- **It checks, then explains.** Choose how much the AI may run by itself with the AI mode in the status bar.
  In **Manual** (the default) it only suggests commands, and they run when you press ▶. In **Auto** it types read-only and changing commands into the terminal and reads the results.
  In **Full allow** it runs even dangerous commands by itself (see [Full allow mode](#full-allow-mode)).
- **One conversation, one flow.** The commands you type, your questions, the AI's words and the commands it runs follow each other in time order on one terminal screen.
  A command the AI ran appears once, as a terminal block marked **AI** with **IN** (command) and **OUT** (output) labels.
  Leaving question mode keeps the conversation in the flow. When the scrollback drops old lines or you clear the screen, the conversation before that point goes with them.
- **See it before it runs.** Long commands wrap so you can read them to the end. The caution or danger mark and the run button sit below the command.
- **Select and copy.** Answers, questions and IN/OUT can be selected by dragging, just like terminal output (double-click for a word, triple-click for a line), and copied with ⌘C.
- **Answers like a conversation.** It summarizes the result, puts it in a table when that helps, and suggests what to do next.
- **One command at a time.** Instead of listing alternatives, it gives a single command that is ready to run, using the names you used.
- **Dangerous commands are run by people.** Even in Auto, dangerous commands such as deleting or killing, uploads and downloads to a file, and commands that change a production server while its lock is on, only run from the ▶ button, next to a risk badge.
- **A checkup in one step.** **AI check** in ⌘K looks at the current server's disk, memory and load right away,
  and the suggestions in a new conversation send common questions with one click.
- **Any model.** Both the Anthropic (Claude) and the OpenAI API formats are supported,
  so compatible servers such as OpenAI, Ollama, vLLM, LiteLLM, OpenRouter, Azure and DeepSeek work too.

#### Full allow mode

Choose **Full allow** as the AI mode in the status bar and the AI runs changing and deleting commands without asking.
Use it to hand over a job with many steps, such as an installation or a configuration change, and watch.

- A confirmation appears before it turns on. It also explains that text mixed into command output can trick the AI into running commands.
- It applies to **this tab only** and is never saved. It is off in new tabs, reconnected tabs and after restarting the app.
  Choosing **Manual** in any tab turns Full allow off in all of them.
- **It can be turned on for production servers**, but the confirmation warns separately that this is one.
- While it is on, the AI mode in the status bar shows **Full allow** in a warning color. While the AI is working, the same mark appears above the input; click it to go back to Auto.
- There is no limit on the number of steps. It continues until the AI answers without a command or you stop it, and waits up to 120 seconds for each command.
  Interactive commands and commands with a `<placeholder>` left in them are not run in this mode either.
- While the AI is working, the **Stop** button (above the input, or the red button in the input while a command the AI typed is running) stops the answer and sends Ctrl+C to the command the AI typed if one is running.

### Block terminal

A command and its output are shown together as **one card**. Your keys go straight to the shell, and the screen is drawn from what the real terminal holds.

- Each card shows who ran it (you or the AI), when, and how long it took. Exit codes are not read, so judge success by the output.
- Hover over a card for **Ask AI** (have the result explained) and a copy button.
- As you type, a dimmed completion is offered from this session's history and common commands. Accept it with Tab or →.
- Press `#` at an empty prompt to turn the input into a question for the AI. The input holds nothing but what you type. The environment (the production lock on production servers), the number of jump hosts (hover for the path, such as `this PC → bastion → web-01`), the AI mode and the model are in the status bar, and move below the input when the status bar is hidden.
  Enter sends. While an answer is arriving, the send button becomes a stop button. Esc only returns the input to the shell; the conversation stays in the flow.
- On screens without an input, such as vim or top, ⌘L still lets you ask. The conversation then covers the raw terminal,
  and steps aside to show it while a command the AI typed is running.
- In front of the input are chips for the system (macOS, Windows or Linux; hover for the exact name), the current folder and that folder's git branch. The branch is only read from `.git/HEAD`; nothing in the folder is ever run.
- Programs that use the whole screen, such as vim, top and tmux, appear as a regular terminal.
- The input stays while a command is running. What you type is sent to the running program with Enter (to answer `[Y/n]`, for example),
  and starts a question to the AI if it begins with `#`. At a password prompt your typing is hidden. The button on the right is ■ (interrupt with Ctrl+C) when the input is empty and ↑ (send) when it is not.
  The input also goes to the program while a command the AI typed is running, so you can answer a `sudo` password or `[Y/n]` right away.
- Tabs, output search, clear screen and ⌘K share the single row at the top of the window.

### <img src="crates/coshell-app/assets/features/safe-guard.svg" width="20"> Safeguards for production servers

| Situation | What CoShell does |
|---|---|
| Read-only commands (`df -h`, `ss -tlnp`) | In Auto, the AI runs them right away (in Manual, it only suggests them) |
| Changing commands (`systemctl restart`, `apt upgrade`) | In Auto, the AI runs them. **On production servers you press ▶ and confirm once more** (production lock) |
| Running something whose content is unknown (`./deploy.sh`, `bash x.sh`, `python3 x.py`, `make`), or a command not known to be read-only | Treated as a changing command |
| Dangerous commands (`rm -rf`, `kill -9`, `DROP TABLE`) and transfers (`scp`, `curl -T`, `curl -o`, `wget`) | Need two clicks everywhere. The AI runs them itself only in a Full allow tab |
| Commands that never end (`top`, `tail -f`, `watch`) | Never run automatically by the AI |
| You are typing, or another program is running | The AI does not step in |
| API keys and passwords in the output | Replaced with `••••••••` before anything is sent to the AI |
| Terminal output from a production server | Confirmed once more before it is sent to the AI |

Risk is judged from the text of the command line. A command that is not on the list counts as read-only, so read unfamiliar commands yourself before running them.
CoShell waits up to 120 seconds for a command the AI typed, then moves on without its result.

A production server's tab and input have an orange outline, and a **Production lock** button appears in the status bar. It is on by default. With it off, only dangerous commands ask twice.

### Managing servers

![Server list organized by group and environment](docs/images/en/servers.png)

- Organize servers by **group** (services, homelab and so on) and **environment** (production, staging, development). Each server is a card with its name, environment, address and jump hosts. Connected servers gather at the top under **Connected**, showing CPU, MEM, DISK and response time. Production is marked in orange.
- ⌘F searches names, addresses and groups. Korean names can be found by their initial consonants alone, such as `ㄹㅈ`. Pick with ↑↓ and connect with Enter.
- Just pick a **jump host (ProxyJump)** to connect through several hops.
- Servers in `~/.ssh/config` are listed too. The file is only read, never changed.
- One ⌘K finds a server and connects to it.

### Sidebar and status bar

- At the top of the sidebar are Manage Servers (⌘O), AI conversation (⌘L), Tunnels and SSH Keys, with Settings at the bottom.
  While you are connected to a server, you can switch between the **Servers** and **Files** panels below them.
- **Servers** panel: grouped by environment (Production, Staging, Development, Other), with search by name or IP. Groups can be collapsed.
  Servers not in use are quiet lines with a name and address. Connected ones become cards with a green dot, CPU, MEM and DISK rings, and latency.
  The plug icon on the right turns into a connect or disconnect button when you hover over it, so clicking a server's name by mistake never connects to it.
  Right-click for the **Edit / Delete** menu.
- **Files** panel: the server's files, with an icon and color for each type. Click the path at the top to jump to a parent folder.
  Drop files or folders to upload them. When you connect to a server, the sidebar switches to its files.
- The dot on a tab is the session's state: green (connected), blue (connecting or running a command), red (disconnected).
- ⌘B hides or shows the sidebar, and dragging its edge changes the width. On macOS the sidebar, tab strip and status bar use the system's glass effect, with a hint of what is behind the window.
- The status bar (⌘J) shows what is happening now (time connected, time the current command has been running, how long the server has been silent), the environment and number of jump hosts, the AI mode and model, latency, and the session's CPU, MEM and DISK use. Latency and usage are left out while the sidebar's server list already shows them.
  Servers update every second and local shells every two. Local shells on macOS are measured the same way as in Activity Monitor and Finder.

### <img src="crates/coshell-app/assets/features/port-forwarding.svg" width="20"> Port tunnels that fit together like blocks

![Server editor: jump host, SSH key, automatic tunnels](docs/images/en/server-editor.png)

You don't need to know syntax like `L:3306:localhost:3306`.

1. **Choose the purpose.** Open a server port, share a local port, or a SOCKS proxy
2. **Choose the service.** Click a chip such as MySQL, PostgreSQL or Redis to fill in the port.
3. **Check it.** It is spelled out for you: "Connecting to localhost:3306 on this PC reaches localhost:3306 on the server".

Save a tunnel with the server and it opens on every connection. While connected, you can add one from **Tunnels** in ⌘K.

### SSH key store

![SSH key list: type, passphrase, note](docs/images/en/ssh-keys.png)

- Lists the keys in `~/.ssh` and the ones saved in CoShell, with their type (such as ED25519) and whether they have a passphrase.
- **Import Key** takes a file or pasted text. The public key is filled in automatically, and the passphrase is stored only in the keychain (and, encrypted, in what [sync](#keep-computers-in-sync) shares and any [backup](#move-to-another-computer) you make).
- In the server editor you **pick a key from a list** instead of typing a path.
- The copy button copies the public key, ready to paste into a server's `authorized_keys`.

### <img src="crates/coshell-app/assets/features/api-bridge.svg" width="20"> Connect the AI your way

![AI settings: profiles and advanced options](docs/images/en/ai-settings.png)

Each profile has its own format (Anthropic or OpenAI), address, model and key. For a proxy or compatible server, open **Advanced**.

- Change the request path, or give a full URL (such as Azure's `?api-version=…`)
- How the key is sent: `x-api-key`, `Authorization: Bearer`, a header name of your choice, or not at all
- Extra headers, max tokens, temperature, `anthropic-version`
- Extra JSON to merge into the request body (such as `thinking` or `reasoning_effort`)

API keys are stored in the OS keychain, not in a settings file. [Sync](#keep-computers-in-sync) and [backups](#move-to-another-computer) include them, encrypted.

### Terminal essentials

Tabs (reorder with ⌘⇧←/→, click to rename), text selection and copy, output search, mouse support in vim and tmux,
⌘-click to open links, color scheme, font and cursor settings, and a UI in English and Korean.
Choosing the **light** color scheme turns the whole app light, not just the terminal.
The terminal font can be searched for and picked from the fixed-width fonts installed on your computer. The default is Hack Nerd Font, which comes with the app.
On macOS, Korean input composes correctly from the first letter.

---

## Getting started

### Download

Get the file for your system from [Releases](https://github.com/softkr/CoShell/releases).

| System | File | Install |
|---|---|---|
| macOS (Apple Silicon) | `CoShell-<version>-macos-arm64.dmg` | Open it and move CoShell to the Applications folder |
| Windows (x64) | `CoShell-<version>-windows-x86_64.zip` | Unzip and run `CoShell.exe` (Windows 10 1809 or later) |
| Linux (x86_64) | `CoShell-<version>-linux-x86_64.tar.gz` | Extract and run `coshell`. Use `coshell.desktop` and `coshell.png` to add it to your menu |

The app is not signed with an Apple or Microsoft certificate yet, so your system may ask for confirmation the first time you run it.

### Build from source

You need Rust (edition 2024).

```bash
git clone https://github.com/softkr/CoShell.git
cd CoShell
cargo run -p coshell-app --release                 # start with a local shell
cargo run -p coshell-app --release -- ssh my-host   # connect straight to a saved server or one in ~/.ssh/config
```

### Install as a macOS app

```bash
scripts/bundle-macos.sh    # target/release/bundle/CoShell.app (ad-hoc signed for local use by default)
scripts/package-dmg.sh     # CoShell-<version>-macos-arm64.dmg
```

Releases are built for Apple Silicon only. The last DMG for Intel Macs is 1.0.0.

To distribute the app, build the bundle with `COSHELL_SIGN_IDENTITY` set, then notarize it with `scripts/notarize-macos.sh`.
See the comments at the top of each script for details.

### Updates

CoShell checks for a new release when it starts and every 10 minutes. When there is one, `↑ Update to 1.x.x` appears in the status bar.
Click it to download the DMG, **check it against the SHA-256 published with the release and the app against CoShell's signature**, replace the app and restart.
If the hash is missing or does not match, or the signature or version is not the expected one, nothing is installed.
Opening **About CoShell** checks once right there, even with automatic checks turned off.
On Windows and Linux the update button opens the release page.

### Connect an AI (1 minute)

1. ⌘, → **AI** → choose a profile (Claude, OpenAI, Ollama, or `+ Add Profile`)
2. Enter the API key → **Save Key** → **Test Connection**
3. Press `#` at a terminal prompt (or ⌘L) and ask. Enter sends, and Esc returns to the shell.
   Set the AI mode in the status bar (Manual, Auto, Full allow) to **Auto** and the AI checks things itself.

Models running on your own computer, such as with Ollama, need no key.

### Keep computers in sync

Servers, settings, AI profiles, saved passwords, API keys and imported SSH keys stay the same on all your computers. CoShell has no server of its own: it uses a folder your computers already share, such as one in iCloud Drive, Dropbox or Syncthing.

1. On the first computer, ⌘, → **Sync & Backup** → **Turn on sync**, and pick the shared folder.
2. Press **Copy link code**.
3. On the other computer, **Turn on sync**, pick the same folder and paste the link code. That is needed once.

- Everything in the folder is encrypted. The link code is the key: it is made by CoShell, kept in the OS keychain, and never put in the folder. Do not send it to anyone, and clear the clipboard after pasting it.
- Changes are looked for every few seconds. How soon they arrive depends on the service that copies the folder. When both computers changed the same thing, the later change wins. (A password changed while CoShell could not sync counts as changed when it next syncs.)
- **Deleting a server, password or key deletes it on the other computers too.** Before sync replaces or deletes a server, password, key or AI profile, a backup is kept in `~/.config/coshell/backups/`; restore it with **Restore backup** and the link code as its password (**Copy link code** stays there for that, even after you turn sync off).
- The first time a computer joins, nothing is deleted: both lists are put together, and the folder's version is used where both have the same server.
- Window size, sidebar and status bar stay each computer's own. So do `~/.ssh` and your `~/.ssh/config`: a synced server never takes the place of one of the same name there.
- If CoShell is open twice on one computer, only the first one syncs.
- **Turn off sync** keeps everything on that computer and removes its file from the folder.

### Move to another computer

1. ⌘, → **Sync & Backup** → **Create backup**: choose a password and where to save the file.
2. Take the `.coshell-backup` file to the other computer.
3. There, ⌘, → **Sync & Backup** → **Restore backup**: pick the file and enter the same password. Check what will change and where the servers connect to, then press **Restore**. Tunnels that would let the server or other computers in through this one are restored only if you check **Restore these tunnels too**.

- It holds your servers, settings and AI profiles, with saved passwords, key passphrases, API keys and the SSH keys imported into CoShell. The whole file is encrypted (Argon2id, AES-256-GCM).
- Keys in `~/.ssh` are not included; servers that use them keep only the path. Servers that are only in `~/.ssh/config` are not included either: take that file along yourself. Window size, the sidebar and status bar, and the AI mode stay as they are on each computer.
- A server with the same alias is replaced by the backup's, and servers only on that computer stay. Deleting a server is not carried over.
- A backup is a copy of that moment. To keep computers the same all the time, use [sync](#keep-computers-in-sync).
- **A backup cannot be opened without its password.** CoShell does not keep the password anywhere.

## Shortcuts

These are for macOS. On Windows and Linux, press Ctrl instead of ⌘.

| Key | Action |
|---|---|
| ⌘K | Search servers and commands |
| ⌘O | Manage servers |
| ⌘T / ⌘W | New local shell / close tab |
| ⌘1–9, ⌘⇧[ / ⌘⇧] | Select a tab, previous / next tab |
| ⌘⇧← / ⌘⇧→ | Move the tab |
| ⌘B | Show or hide the server sidebar |
| ⌘L | Open or close the AI conversation |
| ⌘J | Show or hide the status bar |
| `#` (empty prompt) | Ask the AI |
| Tab / → | Accept the dimmed completion |
| ⌘F, ⌘G / ⌘⇧G | Search the output (or servers, on the server screen), step through results |
| ⌘C / ⌘V | Copy / paste |
| ⌘+ / ⌘− / ⌘0 | Font size |
| ⌘, | Settings (General, Sync & Backup, Servers, SSH Keys, AI) |
| ⌘-click | Open a link |

Click the active tab once more to rename it.

## Data and privacy

| What | Where |
|---|---|
| Server list | `~/.config/coshell/hosts.toml` |
| Settings and window state | `~/.config/coshell/settings.toml` |
| AI profiles | `~/.config/coshell/ai.toml` |
| Imported SSH keys | `~/.config/coshell/keys/` (readable only by you, 0600) |
| Automatic backups made before a restore (last 5) or a change by sync (last 10) | `~/.config/coshell/backups/` (encrypted, readable only by you) |
| Sync | `~/.config/coshell/sync.toml`, `state.coshell-sync` (encrypted), and `CoShell/` in the shared folder (encrypted) |
| Server passwords, key passphrases, API keys, link code | OS keychain (all but the link code are also in encrypted backups and sync files, never in a readable file) |

- `~/.ssh/config` and the keys in `~/.ssh` are only read. `known_hosts` is written only when you trust and save a host key.
- Terminal output is sent to the AI only when it is the result of a command the AI ran, or when you attach it with **Attach Output** in ⌘K or press **Ask AI** on a block. Secrets are masked first.
- For the CPU, MEM and DISK figures in the status bar and on server cards, CoShell keeps one extra SSH channel open per connected server and runs a short shell loop that repeats read-only commands (`/proc/stat`, `/proc/meminfo`, `df`) every second. It ends when the tab closes or the connection drops, and leaves nothing on the terminal screen or in the shell history.
- There is no telemetry. Network requests go only to the servers you connect to, the AI address you set, and GitHub for update checks (`api.github.com`, asking for the latest release every 10 minutes). You can turn update checks off in Settings › General.

## Structure

| Crate | Role |
|---|---|
| `coshell-term` | Terminal emulator core (alacritty_terminal), local PTY |
| `coshell-ssh` | SSH connections, jump chains, host key checks, key authentication, port forwarding, running commands (once or streaming) |
| `coshell-ai` | Clients for the Anthropic and OpenAI formats, profiles, secret masking |
| `coshell-app` | The iced UI application (including the block view, sidebar and resource metrics) |
| `vendor/winit` | winit 0.30.13 with a patch for Korean input on macOS ([COSHELL_PATCH.md](vendor/winit/COSHELL_PATCH.md)) |

```bash
cargo test --workspace
```

The README images are drawn from the app's screens with demo data. An existing file of the same name is only compared against,
so run this with no `*-wgpu.png` files present, then take `-wgpu` off the names.

```bash
COSHELL_README_LANG=en COSHELL_README_DIR="$PWD/docs/images/en" cargo test -p coshell-app readme_screenshots -- --ignored
for f in docs/images/en/*-wgpu.png; do mv "$f" "${f%-wgpu.png}.png"; done
```

Without `COSHELL_README_LANG`, the images are in Korean; those are kept in `docs/images`.

## License

[Apache-2.0](LICENSE)
