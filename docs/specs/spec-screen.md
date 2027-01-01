---
id: spec-screen
type: spec
status: active
tags: [screen, agent, backend, frontend, incus-api, shell]
updated: 2026-12-31
summary: Graphical console of a VM: the agent speaks SPICE to QEMU and sends the app pictures of what changed.
---

# Screen of a VM

## Context
- A VM's text console shows nothing of a desktop, a boot menu or an installer. Harumi asked for "console (VNC)".
- Incus has no VNC. Its graphical console (`type: "vga"`) is SPICE, one socket per channel, for VMs only.
- It has failed if a slow connection shows an old picture instead of the newest one.
- Not goals: sound, USB, clipboard, several monitors, changing the guest's resolution, the guest's pointer shape.

## Approaches
- **The agent speaks SPICE and sends pictures (picked by Claude).** The app gets PNG or JPEG pieces, which the browser and Android decode natively. A slow link skips frames, as the agent sends only what differs from the last picture. Costs CPU on the host while a screen is open.
- SPICE through to the app: no Dart client exists, `spice-html5` is web only, and a slow link would get every frame.
- QEMU's own VNC through `raw.qemu`: needs a change to and a restart of each VM.

## Agent
- Stream kind `incus.screen {project?, instance, force}`; errors as for `incus.console`, plus `no_screen` for a container. An Incus without SPICE gives `incus_error`.
- Incus lets a VM have its text console or its screen open, not both, and only once: the other one gets `console_busy`, and taking over closes what was open.
  So whatever way it ends, the agent closes the `control` socket at once, and also takes up and closes a console that was still being started: Incus would call it busy until then.
- It connects the `control` socket first, then socket `0` once per channel: main, display and inputs.
- Linking: Incus turns SPICE's tickets off, but QEMU still refuses one that it can't decrypt. So the agent sends an empty password, encrypted with the RSA key that QEMU gives (seen with 11.1.2).
- It asks for uncompressed pictures (`PREFERRED_COMPRESSION` off), as this is a local socket, and keeps the screen in memory.
- Drawing: `DRAW_COPY` of 16, 24 and 32 bit bitmaps, `DRAW_FILL`, `COPY_BITS`, black and white fills. QEMU's display without QXL, which Incus uses, only sends the first.
- Changed areas are kept as 64 px tiles. At most 30 times a second, and only while the stream's window has room, they go out as rectangles.
- A frame has what had changed when it started. What changes while it is sent is for the next one: else a guest that always draws, such as a video, would never come to the end of a frame.

## Messages
Both ways the stream is bytes in pieces of any size. Each message is `[u32 length, big-endian][u8 type][data]`, the length counting type and data. Numbers are big-endian.
| To the app | Data |
|---|---|
| 1 size | `u16` width, `u16` height; the picture is black after it |
| 2 picture | `u16` x, y, width, height, then a PNG or JPEG file. x and y are multiples of 64 |
| 3 end of a frame | nothing |

| From the app | Data |
|---|---|
| 1 key | `u8` down (1) or up (0), `u16` PC scan code (set 1; `0xE0xx` for the extended ones) |
| 2 pointer | `u16` x, `u16` y, `u8` buttons (1 left, 2 middle, 4 right) |
| 3 wheel | `u8` up (1) or down (0) |
| 4 shown | nothing; the answer to each end of a frame |

- At most 3 frames are on their way without that answer. The stream's window alone isn't enough: a reverse proxy and the browser buffer more, and the picture would lag behind.

- A piece is a PNG, or a JPEG (quality 85) where that is smaller and the PNG is over 32 KiB. So text stays sharp and photos stay small.
- With a driver for the tablet in the guest the pointer is absolute. The agent asks for that each time QEMU says that it is possible, as it is lost when the guest restarts. Else it turns positions into movements.
- Messages that the agent doesn't know are skipped, so a later app can have more.
- When the stream ends, the agent releases the keys and buttons that are still down and waits until Incus has passed that on, at most 1 s. (QEMU itself lets go of the keys only.) An agent that is killed can't.

## Hub
- `GET /hosts/{host}/instances/{name}/shell?kind=screen&force=`: the shell endpoint, with the same guard, limits, messages and key area (`shell`). `cols` and `rows` are ignored.

## App
- "Screen" beside Shell and Console in a VM's Terminal tab. Scaled to fit; full screen as for a terminal, and on the web it can be popped out into a separate browser window (`/popout/hosts/:h/instances/:n?view=screen`).
- A toolbar action (`Add agent drive` / `Remove agent drive`, `AgentDriveButton`) toggles Incus's `agent:config` CD-ROM device (`agent_disk`) on VMs directly from the Terminal/Screen view and pop-out window so the Incus VM guest agent can be installed without leaving the screen.
- Physical keys go by their position, so the guest's own layout applies. Text from a phone's keyboard is typed as on a US layout.
- Touch: tap is a click, a long press a right click, a drag moves with the button down, two fingers scroll. A row has Ctrl, Alt, Win, Esc, Tab, arrows and Ctrl+Alt+Del.

## Open
- Seen with a real Incus VM (Debian 13) in Chrome. Firefox showed only black until each piece got its own buffer: Flutter 3.50 decodes the whole buffer behind a view there. That fix was seen in Firefox 162 with a replayed picture.
- The pointer isn't seen with a real Incus VM yet. In the test with a real QEMU and a fake Incus only keys were seen to arrive in the guest there, as it had no mouse driver.
- No zoom: a large desktop is tiny on an upright phone. On its side it gets the whole screen.
- A guest without a driver for `virtio-tablet` (Windows before its virtio drivers) gets movements, not positions, so its pointer drifts from the real one; the keyboard works.
- A picture that is over 32 KiB as a PNG is encoded twice, and drawing goes pixel by pixel. Not measured on the hosts.

## See also
- [spec-agent](spec-agent.md), [spec-backend](spec-backend.md), [spec-frontend](spec-frontend.md), [spec-files](spec-files.md)
