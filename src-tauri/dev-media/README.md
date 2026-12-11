# dev-media — the dev fixture lane's embedded media

Binary assets for the **dev fixture lane** only (`LUMICATCH_DEV_FIXTURES=1`,
debug builds). `src/app/fixture.rs` embeds them with `include_bytes!`, and
that whole module sits behind `#[cfg(debug_assertions)]`, so a release
binary never carries these bytes.

They exist so the library detail panel (T U.17b / FR-LB-12) has real media
to preview during the L4 live walk:

| File | What it is | Used by the seed as |
|---|---|---|
| `preview-clip.mp4` | A 3.5 s, 320×180 H.264 (Constrained Baseline, `avc1.420015`) MP4 with an audio-less picture: a dark background, a moving bar, and a frame counter | `{work}.mp4` of every seeded video entry |
| `gallery-page-1.jpg` … `gallery-page-5.jpg` | Five distinct 160×160 JPEG tiles, numbered 1–5 | `{work}_1.jpg` … `{work}_5.jpg` of every seeded gallery entry |

## How they were produced (once, offline)

Neither file is generated at build time or at run time; they were produced
by one-off tooling and committed as bytes — the same arrangement as the
`tiny_jpeg()` cover tile in `fixture.rs`.

- `preview-clip.mp4` — recorded in Chromium 158 through
  `canvas.captureStream()` + `MediaRecorder` with
  `video/mp4;codecs=avc1.42E01E` at 15 fps and a 90 kbit/s target.
- `gallery-page-*.jpg` — drawn with Pillow 12.3 and saved at quality 72.

A test in `fixture.rs` pins what the seed writes from them (the clip is an
MP4 container, each page is a valid JPEG, the five pages differ).

## After a change to the seeded file layout, use a new sandbox

The seed decides whether to run by counting the library's entries, not by
looking at what is in them. A sandbox library seeded before a layout
change keeps its old files: its video entries hold the undecodable
placeholder and its galleries hold a single picture, so opening the detail
panel there shows "this video cannot be played" and a one-page gallery.
That is the old sandbox, not a defect — point `LUMICATCH_DATA_DIR` at a
fresh directory and seed again.

## Changing them

Keep the sizes small (the clip under 64 KiB, each page under 16 KiB): a
thousand-entry seed writes one copy per video entry and five per gallery
entry. If a file is replaced, update the table above.

Do not rename these to carry the words the artifact fake-data gate
forbids in release artifacts; the directory name is deliberately neutral.
