<picture>
  <source media="(prefers-color-scheme: dark)" srcset="design/readme/hero-dark.svg">
  <img src="design/readme/hero-light.svg" alt="Promtuz, above two chat messages that turn into noise and back" width="100%">
</picture>

A messenger that needs no phone number and no company's server in the middle. Chats are end-to-end encrypted, also against future quantum computers, and travel through relays that see only noise. Your account is a key that only you hold.

Written in Rust, with apps for Android and the desktop.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="design/readme/desktop-dark.webp">
    <img src="design/readme/desktop-light.webp" alt="A chat in the desktop app" width="100%">
  </picture>
</p>

## Get it

| | |
|---|---|
| **Android** 8 or later | [APK](https://github.com/promtuz/promtuz/releases/latest). It keeps itself up to date. |
| **macOS** 12 or later, Apple silicon | [Disk image](https://github.com/promtuz/promtuz/releases/latest), preview |
| **Linux** x86-64 | [Archive](https://github.com/promtuz/promtuz/releases/latest), preview |
| **Windows** 64-bit | [Installer](https://github.com/promtuz/promtuz/releases/latest), preview |
| **A relay of your own** | `curl -fsSL https://apt.promtuz.dev/install.sh \| sudo sh`, then the [operator guide](relay/README.md). To join a network it needs a certificate from it. |

The Mac app isn't notarized by Apple yet, so macOS stops it the first time. Allow it under System Settings › Privacy & Security.

There is no iPhone or web app yet.

## What it does

<table>
<tr>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="design/readme/devices-dark.svg"><img src="design/readme/devices-light.svg" alt="A heart sent on a phone shows on a laptop and a tablet too" width="100%"></picture>

**All your devices.** Link phones and computers by scanning a code. History, contacts and settings follow, and a device you remove is cut off from your chats.
</td>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="design/readme/pieces-dark.svg"><img src="design/readme/pieces-light.svg" alt="The parts of a file arrive from two devices until the file is whole" width="100%"></picture>

**Files in pieces.** Big files come in verified parts and carry on where they stopped. In a group, someone who already has one can pass it on.
</td>
</tr>
<tr>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="design/readme/lock-dark.svg"><img src="design/readme/lock-light.svg" alt="Four digits open a lock, and the noise beside it becomes a message" width="100%"></picture>

**Locked chats.** Each has its own code and encryption, and can stay out of the chat list altogether.
</td>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="design/readme/mesh-dark.svg"><img src="design/readme/mesh-light.svg" alt="A message crosses a net of relays. One goes dark, and the next message takes another way" width="100%"></picture>

**No single server.** Relays share the work. One is enough for a network, and with more, one can drop out.
</td>
</tr>
</table>

And the rest you'd expect:

- **Chats and groups** with replies, edits, reactions, read receipts, typing and presence. Groups have owners, admins and rules for what members may do.
- **Photos, videos, voice notes and stickers**, animated ones too. Standard and HD are made smaller and lose their location, Original stays untouched, byte for byte.
- **Backups** only you can open.
- **You choose who reaches you** and who sees your profile, when you're online and what you've read.

Calls are built but switched off while they are being finished.

## How it works

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="design/readme/trip-dark.svg">
  <img src="design/readme/trip-light.svg" alt="A message is readable on the phone and on the laptop, and noise on the relay between them" width="100%">
</picture>

**Relays** pass encrypted messages on and hold them while you're offline, for a limited time. Together they form a distributed hash table for presence and for the keys that start a chat.

**Resolvers** tell the apps which relays there are. **Gateways** wake phones through push, without knowing for which account or why, and store encrypted stickers.

**Your devices** hold everything else.

<table>
<tr>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="design/readme/walls-dark.svg"><img src="design/readme/walls-light.svg" alt="Two phones knock on the wall between them until a hole opens, and a heart goes straight through" width="100%"></picture>

**Straight across when it can.** Two devices knock from both sides until their networks let them through. Where that's blocked, relays forward the encrypted traffic, over TCP if they must.
</td>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="design/readme/wait-dark.svg"><img src="design/readme/wait-light.svg" alt="Messages wait on a relay while a phone sleeps, and move to it when it wakes" width="100%"></picture>

**Asleep is fine.** Messages wait on the relay, sealed, and arrive when the phone is back.
</td>
</tr>
</table>

Servers join a network with a certificate from its CA. That keeps strangers' servers out of the routing, and it is the one thing that isn't decentralized.

### What protects a chat

<table>
<tr>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="design/readme/shells-dark.svg"><img src="design/readme/shells-light.svg" alt="A wave breaks the outer shell around a message, and the inner one holds" width="100%"></picture>

**Two locks, not one.** Every chat's keys come from a proven method and a post-quantum one together. If either is ever broken, the other still holds.
</td>
<td width="50%" valign="top"><picture><source media="(prefers-color-scheme: dark)" srcset="design/readme/words-dark.svg"><img src="design/readme/words-light.svg" alt="Twenty-four words light up one by one, and a key grows with them" width="100%"></picture>

**24 words are your account.** Write them down once and they bring it back on a new device. There is nobody to ask for a reset.
</td>
</tr>
</table>

| | |
|---|---|
| Messages | [MLS (RFC 9420)](https://www.rfc-editor.org/rfc/rfc9420) through [OpenMLS](https://github.com/openmls/openmls), with X-Wing (X25519 and ML-KEM-768) for post-quantum secrecy |
| Accounts | An Ed25519 key, sealed by Android Keystore, the Mac's keychain or the system's own key store |
| Connections | QUIC with TLS 1.3, or TLS over TCP where UDP is blocked |
| Backups | XChaCha20-Poly1305 with a key made from the account's |

What it doesn't hide: a relay you use sees your IP address, which accounts exchange messages through it, and when. Nobody outside the project has audited the code.

## What's inside

```
libcore/    Everything the apps share: accounts, encryption, chats, transfers and storage
android/    The Android app, in Kotlin and Compose
desktop/    The macOS, Linux and Windows app, in Rust on GPUI
relay/      Passes messages on and keeps them for whoever is offline
resolver/   Knows which relays there are
gateway/    Push and encrypted stickers
common/     Crypto and wire types that all of them use
media/      AVIF images
tools/      Release scripts, bindings, licenses and a simulator
ios/        An early scaffold
web/        promtuz.dev
```

[Building](BUILDING.md) · [Desktop](desktop/README.md) · [Run a relay](relay/README.md) · [Releases](https://github.com/promtuz/promtuz/releases)

## License

[AGPL-3.0-or-later](LICENSE). This is a personal project, made to find out what it takes to build one of these from the ground up.

<picture><source media="(prefers-color-scheme: dark)" srcset="design/readme/lake-dark.svg"><img src="design/readme/lake-light.svg" alt="A lake of dots, at sunset or under a moon" width="100%"></picture>
