# Native Windows media

The full Windows build uses a single shared encoder and dynamic Media Foundation hardware MFTs, not a bundled vendor SDK. Intel, AMD and NVIDIA availability depends on the installed driver, the capture adapter and actual transform initialization. H.264 software fallback uses OpenH264. Web viewers use their browser’s decoder; the publisher is not a decoder.

When H.265 is compiled in, the publisher probes NV12-to-HEVC hardware registration. It offers HEVC Main alongside H.264; **all current viewers must negotiate both before the single shared stream switches**. A joining/negotiating/H.264-only viewer makes the publisher use H.264; no silent black screen or second full-time encoder is required by this policy. A software-only configuration never advertises HEVC. The capture/convert and RTP paths remain shared across viewers.

If a driver refuses HEVC or cannot produce usable Annex-B VPS/SPS/PPS and a first random-access picture, disable HEVC for that capture pipeline and switch back to H.264. A browser that reports codec support but fails to produce a first frame or stalls requests a new session without H.265 when its codec-preferences API is available. Use viewer Stats to verify the *actual* inbound codec. Hardware enumeration, desktop capture, encoded quality, latency, and true vendor driver compatibility still need physical testing.

CI builds `ss-app` twice from the same lockfile, once with the default `native-hevc` feature and once with `--no-default-features`, and reports executable byte counts in the Windows job summary. The downloadable executable is the full build.

## Native file/text exchange

In **Viewers**, choose **Enable exchange** for exactly one connected peer. This permission is independent of keyboard/mouse control. Click **Offer file** and choose a regular file, or **Offer clipboard text** to share plain text. The receiver must accept each offer. Inbound content stays in memory until **Save received file** or **Copy received text**; Save As never overwrites an existing file. Disabling exchange closes the data channel without stopping video. Disconnecting or changing source loses the grant. Files are limited to 32 MiB and clipboard text to 64 KiB per peer. No background clipboard sync. Unopened incoming content can be replaced by the next locally accepted offer.
