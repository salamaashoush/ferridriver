//! Video encoding through an ffmpeg subprocess, as Playwright's
//! `FfmpegVideoRecorder` does it: each JPEG frame goes down stdin once,
//! wrapped in Matroska with its own timestamp (`ebml`), and ffmpeg holds
//! frames for as long as their timestamps say. No compile-time ffmpeg/libav
//! dependency: the binary is `FERRIDRIVER_FFMPEG`, the one `ferridriver
//! install ffmpeg` fetched, Playwright's, or `ffmpeg` on PATH.
//!
//! Encodes to `WebM` using `libvpx-vp9` (VP9) or `libvpx` (VP8) with
//! Playwright's realtime settings, falling back to `libx264` into MP4 when
//! neither VPX encoder is available.

mod ebml;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

use crate::error::{FerriError, Result};

/// Safely convert f64 to i64 via string formatting (avoids clippy `cast_possible_truncation`).
fn f64_to_i64(v: f64) -> i64 {
  if !v.is_finite() {
    return 0;
  }
  format!("{v:.0}").parse::<i64>().unwrap_or(0)
}

/// Supported video encoders in preference order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoEncoder {
  Vp9,
  Vp8,
  H264,
}

impl VideoEncoder {
  /// Parse the preferred supported encoder from `ffmpeg -hide_banner -encoders`
  /// stdout. Preference order: `libvpx-vp9` (VP9) > `libvpx` (VP8) > `libx264`
  /// (H.264). Matches exact video encoder tokens so `libvpx-vp9` is not
  /// confused with `libvpx` and descriptions are ignored.
  fn parse_encoder_from_list(stdout: &str) -> Option<Self> {
    let mut has_vp9 = false;
    let mut has_vp8 = false;
    let mut has_h264 = false;

    for line in stdout.lines() {
      let mut parts = line.split_whitespace();
      let Some(flags) = parts.next() else { continue };
      let Some(name) = parts.next() else { continue };
      if !flags.starts_with('V') {
        continue;
      }
      match name {
        "libvpx-vp9" => has_vp9 = true,
        "libvpx" => has_vp8 = true,
        "libx264" => has_h264 = true,
        _ => {},
      }
    }

    if has_vp9 {
      Some(Self::Vp9)
    } else if has_vp8 {
      Some(Self::Vp8)
    } else if has_h264 {
      Some(Self::H264)
    } else {
      None
    }
  }

  const fn extension(self) -> &'static str {
    match self {
      Self::Vp9 | Self::Vp8 => "webm",
      Self::H264 => "mp4",
    }
  }

  const fn content_type(self) -> &'static str {
    match self {
      Self::Vp9 | Self::Vp8 => "video/webm",
      Self::H264 => "video/mp4",
    }
  }
}

enum ProbeResult {
  Supported(VideoEncoder),
  NoSupportedEncoder,
  Unusable,
}

fn probe_ffmpeg(binary: &Path) -> ProbeResult {
  let Ok(output) = Command::new(binary)
    .args(["-hide_banner", "-encoders"])
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .output()
  else {
    return ProbeResult::Unusable;
  };
  if !output.status.success() {
    return ProbeResult::Unusable;
  }
  match VideoEncoder::parse_encoder_from_list(&String::from_utf8_lossy(&output.stdout)) {
    Some(encoder) => ProbeResult::Supported(encoder),
    None => ProbeResult::NoSupportedEncoder,
  }
}

fn ffmpeg_candidates() -> Vec<PathBuf> {
  let mut candidates = Vec::new();
  let mut push_unique = |path: PathBuf| {
    if !candidates.contains(&path) {
      candidates.push(path);
    }
  };
  if let Some(env_path) = std::env::var_os("FERRIDRIVER_FFMPEG")
    .map(PathBuf::from)
    .filter(|path| path.is_file())
  {
    push_unique(env_path);
  }
  if let Some(installed) = crate::install::BrowserInstaller::new()
    .find_installed_ffmpeg()
    .map(PathBuf::from)
  {
    push_unique(installed);
  }
  if let Some(playwright) = crate::install::find_playwright_browser(crate::install::CachedBrowser::Ffmpeg) {
    push_unique(playwright);
  }
  push_unique(PathBuf::from("ffmpeg"));
  candidates
}

fn resolve_from_candidates(
  candidates: &[PathBuf],
  mut probe: impl FnMut(&Path) -> ProbeResult,
) -> Result<(PathBuf, VideoEncoder)> {
  let mut without_encoder = Vec::new();
  for candidate in candidates {
    match probe(candidate) {
      ProbeResult::Supported(encoder) => return Ok((candidate.clone(), encoder)),
      ProbeResult::NoSupportedEncoder => without_encoder.push(candidate.display().to_string()),
      ProbeResult::Unusable => {},
    }
  }
  if without_encoder.is_empty() {
    Err(FerriError::Unsupported(
      "ffmpeg not found (checked FERRIDRIVER_FFMPEG, ferridriver cache, Playwright cache, and PATH). \
       Install it to record video: ferridriver install ffmpeg (or put ffmpeg on PATH)"
        .into(),
    ))
  } else {
    Err(FerriError::Unsupported(format!(
      "no ffmpeg binary with a supported video encoder (libvpx-vp9, libvpx, or libx264) found; \
       checked: {}. Install one with `ferridriver install ffmpeg` or set FERRIDRIVER_FFMPEG",
      without_encoder.join(", ")
    )))
  }
}

/// Resolve the ffmpeg binary and its preferred supported encoder in priority
/// order (`FERRIDRIVER_FFMPEG`, ferridriver's cache, Playwright's cache, then
/// `ffmpeg` on PATH), skipping candidates that cannot run or lack a supported
/// video encoder. Cached after the first call.
///
/// # Errors
///
/// Returns an error if no candidate ffmpeg binary has a supported encoder.
fn resolve_ffmpeg() -> Result<(&'static Path, VideoEncoder)> {
  static FFMPEG: OnceLock<Result<(PathBuf, VideoEncoder)>> = OnceLock::new();
  FFMPEG
    .get_or_init(|| resolve_from_candidates(&ffmpeg_candidates(), probe_ffmpeg))
    .as_ref()
    .map(|(path, encoder)| (path.as_path(), *encoder))
    .map_err(Clone::clone)
}

/// Return the correct file extension based on available encoder.
#[must_use]
pub fn video_extension() -> &'static str {
  resolve_ffmpeg().map_or("webm", |(_, encoder)| encoder.extension())
}

/// Return the correct MIME type based on available encoder.
#[must_use]
pub fn video_content_type() -> &'static str {
  resolve_ffmpeg().map_or("video/webm", |(_, encoder)| encoder.content_type())
}

/// Compute bitrate (kbps) and thread count scaled from Playwright's
/// 800x450 at 25 fps (1 Mbit/s) baseline so a large or fast recording
/// stays sharp and keeps up in realtime.
fn vpx_rate_budget(width: u32, height: u32, fps: u32) -> (i64, i64) {
  let pixel_rate = f64::from(width) * f64::from(height) * f64::from(fps);
  let scale = (pixel_rate / (800.0 * 450.0 * 25.0)).max(1.0);
  let bitrate = f64_to_i64(scale * 1000.0);
  let threads = f64_to_i64((scale / 4.0).ceil()).clamp(1, 8);
  (bitrate, threads)
}

/// Playwright's VP9 settings (`videoRecorder.ts`): realtime encoding with
/// no lookahead, and a bitrate and thread count that grow with the pixel
/// rate over the 800x450 at 25 fps its 1 Mbit/s budget was tuned for.
fn vp9_args(width: u32, height: u32, fps: u32) -> Vec<String> {
  let (bitrate, threads) = vpx_rate_budget(width, height, fps);
  let tile_columns = match threads {
    1 => 0,
    2 => 1,
    3 | 4 => 2,
    _ => 3,
  };
  [
    "-c:v",
    "libvpx-vp9",
    "-qmin",
    "0",
    "-qmax",
    "50",
    "-crf",
    "8",
    "-deadline",
    "realtime",
    "-cpu-used",
    "8",
    "-lag-in-frames",
    "0",
  ]
  .into_iter()
  .map(String::from)
  .chain([
    "-b:v".to_string(),
    format!("{bitrate}k"),
    "-threads".to_string(),
    threads.to_string(),
    "-tile-columns".to_string(),
    tile_columns.to_string(),
    "-row-mt".to_string(),
    "1".to_string(),
  ])
  .collect()
}

/// Playwright's realtime `WebM` VP8 settings for `libvpx`-only builds (such as
/// Playwright's cached ffmpeg). Omits VP9-only flags (`-tile-columns`,
/// `-row-mt`).
fn vp8_args(width: u32, height: u32, fps: u32) -> Vec<String> {
  let (bitrate, threads) = vpx_rate_budget(width, height, fps);
  [
    "-c:v",
    "libvpx",
    "-qmin",
    "0",
    "-qmax",
    "50",
    "-crf",
    "8",
    "-deadline",
    "realtime",
    "-cpu-used",
    "8",
    "-lag-in-frames",
    "0",
  ]
  .into_iter()
  .map(String::from)
  .chain([
    "-b:v".to_string(),
    format!("{bitrate}k"),
    "-threads".to_string(),
    threads.to_string(),
  ])
  .collect()
}

/// Spawn an ffmpeg process that reads JPEG frames from stdin and writes video.
/// Uses the same codec settings as Playwright.
fn spawn_ffmpeg(output_path: &Path, width: u32, height: u32, fps: u32) -> Result<Child> {
  let (ffmpeg, encoder) = resolve_ffmpeg()?;
  let w = width & !1;
  let h = height & !1;

  // Playwright's FfmpegVideoRecorder input:
  //   -f matroska -i pipe:0                  -- timestamped MJPEG frames on stdin
  //   -fpsprobesize 0 -probesize 32
  //   -analyzeduration 0                     -- start without buffering to analyse
  //   -r {fps}                               -- constant output rate; ffmpeg holds
  //                                             each frame until the next one's time
  //   -y -an                                 -- overwrite, no audio
  // `-avioflags direct` would break Matroska parsing, which needs the
  // input buffering it turns off.
  let mut args: Vec<String> = vec![
    "-loglevel".into(),
    "error".into(),
    "-f".into(),
    "matroska".into(),
    "-fpsprobesize".into(),
    "0".into(),
    "-probesize".into(),
    "32".into(),
    "-analyzeduration".into(),
    "0".into(),
    "-i".into(),
    "pipe:0".into(),
    "-y".into(),
    "-an".into(),
    "-r".into(),
    fps.to_string(),
  ];

  // Codec-specific settings (matching Playwright)
  match encoder {
    VideoEncoder::Vp9 => args.extend(vp9_args(w, h, fps)),
    VideoEncoder::Vp8 => args.extend(vp8_args(w, h, fps)),
    VideoEncoder::H264 => args.extend(
      [
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-crf",
        "23",
        "-tune",
        "fastdecode",
        "-threads",
        "1",
      ]
      .map(String::from),
    ),
  }

  // A screencast shared with another consumer can run larger than this
  // recording asked for, so frames that do not fit are scaled down rather
  // than cropped.
  args.extend([
    "-vf".into(),
    format!(
      "scale='min(iw,{w})':'min(ih,{h})':force_original_aspect_ratio=decrease,pad={w}:{h}:0:0:gray,crop={w}:{h}:0:0"
    ),
  ]);

  args.extend([
    "-metadata".into(),
    format!("creation_time={}", crate::tracing::now_iso8601()),
  ]);
  args.push(output_path.to_string_lossy().into_owned());

  crate::backend::process::spawn_exclusive(|| {
    Command::new(ffmpeg)
      .args(&args)
      .stdin(Stdio::piped())
      .stdout(Stdio::null())
      .stderr(Stdio::piped())
      .spawn()
  })
  .map_err(|e| FerriError::backend(format!("failed to spawn ffmpeg: {e}")))
}

/// Encode a recording the screencast never sent a frame to, which ffmpeg
/// would otherwise refuse to write: Playwright's `_stop` writes
/// `createWhiteImage`, a white JPEG at quality 80, at the stop time, so
/// the file still exists at the right size.
fn encode_blank(output_path: &Path, width: u32, height: u32, fps: u32, stop: f64) -> Result<()> {
  let white = image::RgbImage::from_pixel(width.max(1), height.max(1), image::Rgb([255, 255, 255]));
  let mut jpeg = Vec::new();
  image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
    .encode_image(&white)
    .map_err(|e| FerriError::backend(format!("white frame: {e}")))?;
  encode_frames(vec![(jpeg, stop)], stop, output_path, width, height, fps)
}

/// What the recorder feeds the encoder: frames stamped with seconds since
/// the recording started, then the time the recording stopped.
pub(crate) enum EncoderInput {
  Frame { jpeg: Vec<u8>, at: f64 },
  End { at: f64 },
}

/// The write side of Playwright's recorder: the Matroska header once, then
/// each frame once in its own timestamped cluster. ffmpeg's `-r` holds a
/// frame until the next one's time, so an idle page costs nothing here.
struct FrameWriter<W: Write> {
  out: W,
  last: Option<(Vec<u8>, f64)>,
}

impl<W: Write> FrameWriter<W> {
  fn new(mut out: W) -> std::io::Result<Self> {
    out.write_all(&ebml::header())?;
    Ok(Self { out, last: None })
  }

  /// A frame `at` seconds after the recording started.
  fn frame(&mut self, jpeg: Vec<u8>, at: f64) -> std::io::Result<()> {
    self.emit(&jpeg, at)?;
    self.last = Some((jpeg, at));
    Ok(())
  }

  fn emit(&mut self, jpeg: &[u8], at: f64) -> std::io::Result<()> {
    let ms = u64::try_from(f64_to_i64((at * 1000.0).round())).unwrap_or(0);
    self.out.write_all(&ebml::cluster_header(ms, jpeg.len()))?;
    self.out.write_all(jpeg)
  }

  /// The last frame once more, at the stop or a second after it arrived,
  /// whichever is later (Playwright's `_stop`): a frame is shown only
  /// until the next one's time, so the final one needs a successor to be
  /// shown at all, and the page's final state stays on screen.
  fn finish(mut self, stop: Option<f64>) -> std::io::Result<W> {
    if let Some((jpeg, at)) = self.last.take() {
      let held = stop.map_or(1.0, |stop| (stop - at).max(1.0));
      self.emit(&jpeg, at + held)?;
    }
    Ok(self.out)
  }
}

fn finish_ffmpeg(child: Child) -> Result<()> {
  let output = child
    .wait_with_output()
    .map_err(|e| FerriError::backend(format!("ffmpeg wait: {e}")))?;
  if !output.status.success() {
    let stderr = String::from_utf8_lossy(&output.stderr);
    return Err(FerriError::backend(format!(
      "ffmpeg exited with {}: {stderr}",
      output.status
    )));
  }
  Ok(())
}

/// Channel-driven encoding: pipe JPEG frames to ffmpeg subprocess as they arrive.
/// Runs on a blocking thread concurrently with the test.
///
/// # Errors
///
/// Returns an error if ffmpeg cannot be spawned or exits with an error.
pub(crate) fn encode_stream(
  mut rx: tokio::sync::mpsc::Receiver<EncoderInput>,
  output_path: &Path,
  width: u32,
  height: u32,
  fps: u32,
) -> Result<()> {
  // Wait for the first frame before spawning the encoder. If none ever
  // arrives (a page that never produced a compositor frame, e.g. a data:
  // URL closed right after navigation), ffmpeg would exit with "Output
  // file does not contain any stream". Playwright's `_stop` writes a white
  // frame then, and so does `encode_blank`.
  let (first, first_at) = match rx.blocking_recv() {
    Some(EncoderInput::Frame { jpeg, at }) => (jpeg, at),
    Some(EncoderInput::End { at }) => return encode_blank(output_path, width, height, fps, at),
    None => return encode_blank(output_path, width, height, fps, 1.0),
  };

  let mut child = spawn_ffmpeg(output_path, width, height, fps)?;
  let stdin = child
    .stdin
    .take()
    .ok_or_else(|| FerriError::backend("failed to open ffmpeg stdin"))?;

  // A write fails only when ffmpeg has gone, and its exit status says why.
  if let Ok(mut writer) = FrameWriter::new(stdin) {
    let mut stop = None;
    let mut written = writer.frame(first, first_at);
    while written.is_ok() {
      match rx.blocking_recv() {
        Some(EncoderInput::Frame { jpeg, at }) => written = writer.frame(jpeg, at),
        Some(EncoderInput::End { at }) => {
          stop = Some(at);
          break;
        },
        None => break,
      }
    }
    if written.is_ok() {
      // Closing stdin is what tells ffmpeg the recording ended.
      drop(writer.finish(stop));
    }
  }
  finish_ffmpeg(child)
}

/// Batch encode buffered `(jpeg, seconds since start)` frames into a video
/// that ends `end` seconds after the start.
///
/// # Errors
///
/// Returns an error if ffmpeg cannot be spawned or exits with an error.
pub(crate) fn encode_frames(
  frames: Vec<(Vec<u8>, f64)>,
  end: f64,
  output_path: &Path,
  width: u32,
  height: u32,
  fps: u32,
) -> Result<()> {
  let mut child = spawn_ffmpeg(output_path, width, height, fps)?;
  let stdin = child
    .stdin
    .take()
    .ok_or_else(|| FerriError::backend("failed to open ffmpeg stdin"))?;
  if let Ok(mut writer) = FrameWriter::new(stdin) {
    let written = frames.into_iter().try_for_each(|(jpeg, at)| writer.frame(jpeg, at));
    if written.is_ok() {
      drop(writer.finish(Some(end)));
    }
  }
  finish_ffmpeg(child)
}

#[cfg(test)]
mod tests {
  use std::path::PathBuf;

  use super::{FrameWriter, ProbeResult, VideoEncoder, ebml, resolve_from_candidates, vp8_args, vp9_args};

  #[test]
  fn parse_encoder_vp8_only_playwright_output() {
    let stdout = "\
Encoders:
 V..... = Video
 A..... = Audio
 S..... = Subtitle
 .F.... = Frame-level multithreading
 ..S... = Slice-level multithreading
 ...X.. = Codec is experimental
 ....B. = Supports draw_horiz_band
 .....D = Supports direct rendering method 1
 ------
 V..... libvpx               libvpx VP8 (codec vp8)
";
    assert_eq!(VideoEncoder::parse_encoder_from_list(stdout), Some(VideoEncoder::Vp8));
  }

  #[test]
  fn parse_encoder_prefers_vp9_over_vp8_and_h264() {
    let stdout = "\
Encoders:
 ------
 V..... libvpx               libvpx VP8 (codec vp8)
 V..... libvpx-vp9           libvpx VP9 (codec vp9)
 V....D libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10 (codec h264)
";
    assert_eq!(VideoEncoder::parse_encoder_from_list(stdout), Some(VideoEncoder::Vp9));
  }

  #[test]
  fn parse_encoder_h264_only() {
    let stdout = "\
Encoders:
 ------
 V..... mjpeg                MJPEG (Motion JPEG)
 V....D libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10 (codec h264)
";
    assert_eq!(VideoEncoder::parse_encoder_from_list(stdout), Some(VideoEncoder::H264));
  }

  #[test]
  fn parse_encoder_none_when_no_supported_encoder_present() {
    let stdout = "\
Encoders:
 V..... = Video
 ------
 V..... mjpeg                MJPEG (Motion JPEG)
 V..... libx264rgb           libx264 H.264 RGB
 A..... libopus              libopus Opus
";
    assert_eq!(VideoEncoder::parse_encoder_from_list(stdout), None);
    assert_eq!(VideoEncoder::parse_encoder_from_list(""), None);
  }

  #[test]
  fn vp8_args_uses_libvpx_without_vp9_or_x264_flags() {
    let args = vp8_args(1280, 720, 25);
    assert!(args.windows(2).any(|pair| pair == ["-c:v", "libvpx"]));
    assert!(!args.iter().any(|arg| arg == "-preset"));
    assert!(!args.iter().any(|arg| arg == "-tile-columns"));
    assert!(!args.iter().any(|arg| arg == "-row-mt"));
  }

  #[test]
  fn vp9_args_uses_libvpx_vp9() {
    let args = vp9_args(1280, 720, 25);
    assert!(args.windows(2).any(|pair| pair == ["-c:v", "libvpx-vp9"]));
    assert!(args.iter().any(|arg| arg == "-tile-columns"));
    assert!(args.iter().any(|arg| arg == "-row-mt"));
  }

  #[test]
  fn encoder_extension_and_content_type() {
    assert_eq!(VideoEncoder::Vp9.extension(), "webm");
    assert_eq!(VideoEncoder::Vp9.content_type(), "video/webm");
    assert_eq!(VideoEncoder::Vp8.extension(), "webm");
    assert_eq!(VideoEncoder::Vp8.content_type(), "video/webm");
    assert_eq!(VideoEncoder::H264.extension(), "mp4");
    assert_eq!(VideoEncoder::H264.content_type(), "video/mp4");
  }

  #[test]
  fn resolve_from_candidates_skips_builds_without_supported_encoder() {
    let stripped = PathBuf::from("/cache/playwright/ffmpeg");
    let system = PathBuf::from("ffmpeg");
    let candidates = vec![stripped.clone(), system.clone()];

    let (chosen, encoder) = resolve_from_candidates(&candidates, |path| {
      if path == stripped {
        ProbeResult::NoSupportedEncoder
      } else {
        ProbeResult::Supported(VideoEncoder::H264)
      }
    })
    .unwrap();

    assert_eq!(chosen, system);
    assert_eq!(encoder, VideoEncoder::H264);
  }

  #[test]
  fn resolve_from_candidates_reports_checked_binaries_when_none_supported() {
    let stripped = PathBuf::from("/cache/playwright/ffmpeg");
    let err = resolve_from_candidates(&[stripped], |_| ProbeResult::NoSupportedEncoder).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("/cache/playwright/ffmpeg"), "unexpected error: {msg}");
    assert!(msg.contains("libvpx-vp9"), "unexpected error: {msg}");
  }

  /// The `(timestamp ms, frame)` clusters a writer produced, read back.
  fn clusters(stream: &[u8]) -> Vec<(u64, Vec<u8>)> {
    let header = ebml::header();
    assert!(stream.starts_with(&header));
    let mut rest = &stream[header.len()..];
    let mut out = Vec::new();
    while !rest.is_empty() {
      // Cluster id (4), size vint (1-2), E7 + size + timestamp, A3 + size + 4-byte head, frame.
      assert_eq!(&rest[..4], &[0x1F, 0x43, 0xB6, 0x75]);
      let size_len = if rest[4] & 0x80 != 0 { 1 } else { 2 };
      let mut at = 4 + size_len;
      assert_eq!(rest[at], 0xE7);
      let ts_len = usize::from(rest[at + 1] & 0x7F);
      let ts = rest[at + 2..at + 2 + ts_len]
        .iter()
        .fold(0u64, |acc, byte| (acc << 8) | u64::from(*byte));
      at += 2 + ts_len;
      assert_eq!(rest[at], 0xA3);
      let (block_len, vint_len) = if rest[at + 1] & 0x80 != 0 {
        (usize::from(rest[at + 1] & 0x7F), 1)
      } else {
        ((usize::from(rest[at + 1] & 0x3F) << 8) | usize::from(rest[at + 2]), 2)
      };
      let frame_start = at + 1 + vint_len + 4;
      let frame_end = at + 1 + vint_len + block_len;
      out.push((ts, rest[frame_start..frame_end].to_vec()));
      rest = &rest[frame_end..];
    }
    out
  }

  #[test]
  fn each_frame_is_written_once_with_its_time() {
    let mut writer = FrameWriter::new(Vec::new()).unwrap();
    writer.frame(vec![1; 3], 0.1).unwrap();
    writer.frame(vec![2; 200], 0.5).unwrap();
    let stream = writer.finish(Some(5.72)).unwrap();
    // The last frame is repeated at the stop, so it is held until then.
    assert_eq!(
      clusters(&stream),
      vec![(100, vec![1; 3]), (500, vec![2; 200]), (5_720, vec![2; 200])]
    );
  }

  #[test]
  fn the_last_frame_is_held_for_at_least_a_second() {
    let mut writer = FrameWriter::new(Vec::new()).unwrap();
    writer.frame(vec![7], 2.0).unwrap();
    let stream = writer.finish(Some(2.25)).unwrap();
    assert_eq!(clusters(&stream), vec![(2_000, vec![7]), (3_000, vec![7])]);
    // A recording abandoned without a stop time is held the same second.
    let mut writer = FrameWriter::new(Vec::new()).unwrap();
    writer.frame(vec![7], 0.0).unwrap();
    assert_eq!(
      clusters(&writer.finish(None).unwrap()),
      vec![(0, vec![7]), (1_000, vec![7])]
    );
  }
}
