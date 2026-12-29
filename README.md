# Link

A private web browser for Windows, written in Rust. Pages are shown by Microsoft's WebView2; everything around them, from the tabs to the ad blocker and the VPN, is Link's own Rust code.

Link for Mac and Linux is still the older Electron version. Its source is at the tag [`v1.0.3`](https://github.com/Alex666afk/link-browser/tree/v1.0.3).

## Install

Download the latest version from the [Releases page](https://github.com/Alex666afk/link-browser/releases/latest) or from [link.northwire.app](https://link.northwire.app).

**Windows 10 and 11:** run `Link-Setup-x.y.z.exe` to install Link, or `Link-Portable-x.y.z.exe` to run it without installing. Windows SmartScreen may warn that the app is unrecognized. Click **More info → Run anyway**. If you had the Electron version, the installer replaces it and keeps your bookmarks, history, passwords and settings.

**macOS (1.0.1):** download `Link-1.0.1-mac-arm64.dmg` for Apple-silicon Macs or `Link-1.0.1-mac-x64.dmg` for Intel Macs, open it, and drag Link into Applications. Link isn't notarized by Apple, so the first time you have to allow it: open **System Settings → Privacy & Security** and click **Open Anyway** next to Link.

**Linux (1.0.3):** install the `.deb`, or make the `.AppImage` executable and run it.

## Features

- **Link Search**: Link's own search page and the default. It shows ad-free web results, related searches and matches from your own bookmarks and history, and it goes through the VPN when that's on.
- **Live cards in Link Search**: cards appear above the results for searches like `map of paris`, `timer 10 min`, `12*(3+4)`, `10 km to miles`, `weather in tokyo`, `define serendipity` and `flip a coin`.
- **Other search engines**: 12 more built in, plus your own.
- **Link Protect**: blocks ads (also on YouTube), trackers and cookie banners. HTTPS upgrades, Global Privacy Control, WebRTC leak protection and permission prompts.
- **VPN**: built in and free, through the Tor network, with a choice of country. You can also use your own SOCKS5 or HTTPS server. Pages stop loading if the VPN drops, so your real IP address doesn't leak.
- **Ultra RAM Saver**: keeps all of Link under 150 MB, whatever you open. Many features are off while it's on, and Link tells you which before it starts.
- **Chrome extensions**: from the Chrome Web Store ("Add to Link" in the address bar) or an unpacked folder.
- **Import**: bookmarks, history, cookies and extensions from other browsers, and passwords from exported files.
- A sidebar with tabs, bookmarks, history and downloads, a command palette, private tabs, a password manager, video downloads, find in page, zoom, and light, dark and system themes with an accent color.

## Build

You need Windows, Rust with the `x86_64-pc-windows-gnu` toolchain, and `windres` (it comes with MinGW-w64).

```
cargo test
cargo build --release
sh tools/pack.sh target/release/link.exe out
```

The result in `out/` is the installer, the portable version and `latest.yml`, which Link reads to find updates.

## Release

1. Set the version in `Cargo.toml` and write `notes/<version>.md`.
2. Push a tag such as `v1.1.1`. GitHub builds it and publishes it as a preview, which nobody is updated to yet.
3. Try the files. Then put the version in `.github/live` and push: now it's the latest version, and Link updates to it.

## Layout

- `src/main.rs`, `app.rs`, `view.rs`, `settings.rs`, `theme.rs`: the window and everything in it
- `src/engine.rs`: pages and tabs, through WebView2
- `src/block.rs`, `vpn.rs`, `vault.rs`, `extensions.rs`, `import.rs`: blocking, VPN, passwords and cookies, extensions, imports
- `src/cap.rs`, `light.rs`: Ultra RAM Saver
- `src/install.rs`: installing, updating and removing
- `website/`: an older website for Link

## License

MIT. The open-source software built into Link and its licenses are listed in [THIRD-PARTY.txt](THIRD-PARTY.txt).
