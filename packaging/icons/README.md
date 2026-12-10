# Work Chat icon

`work-chat.svg` is the master: the word "Chat" in Inter Display Bold on a
dark gradient, in the app's Night palette (`#1a1b20` to `#0b0c0f`, text
`#f4f4f5`). The lettering is outlined, so the SVGs need no font. Each
platform shapes it its own way:

- `macos/WorkChat.icns` (and `.svg`): Apple's grid, an 824 body with shadow
  on a 1024 canvas; bundled by `scripts/dev-bundle.sh`.
- `windows/work-chat.ico` (and `.svg`): 16 to 256 px; embedded in the
  executable by `crates/app/build.rs`.
- `linux/hicolor/`: scalable SVG and 16 to 512 px PNGs, named by the app id
  `dev.workchat.WorkChat`, like `packaging/linux/dev.workchat.WorkChat.desktop`.

Sizes of 32 px and below use larger lettering so "Chat" stays legible.

Inter is © The Inter Project Authors, under the SIL Open Font License 1.1;
the outlines here are made from it.
