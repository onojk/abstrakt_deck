use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::time::Instant;

/// Output frame rate. Capture is paced to this on the wall clock, so file
/// duration always equals recording time regardless of render fps.
pub const RECORD_FPS: u32 = 30;

pub struct Recorder {
    ffmpeg: Child,
    ffmpeg_stdin: ChildStdin,
    pub start_time: Instant,
    pub frame_count: u64,
    #[allow(dead_code)] pub width: u32,
    #[allow(dead_code)] pub height: u32,
    pub output_path: PathBuf,
}

impl Recorder {
    pub fn start(width: u32, height: u32) -> Result<Self, String> {
        let output_dir = dirs::video_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join("Videos")))
            .ok_or_else(|| "Could not find Videos dir".to_string())?
            .join("abstrakt-deck");
        std::fs::create_dir_all(&output_dir)
            .map_err(|e| format!("Failed to create output dir: {}", e))?;

        let timestamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let output_path = output_dir.join(format!("abstrakt-deck-{}.mp4", timestamp));

        log::info!("Starting recording to {}", output_path.display());

        let mut ffmpeg = crate::ffmpeg::command()
            .args([
                "-y",
                "-f", "rawvideo",
                "-pixel_format", "rgba",
                "-video_size", &format!("{}x{}", width, height),
                "-framerate", &RECORD_FPS.to_string(),
                "-i", "-",
                "-c:v", "libx264",
                "-preset", "medium",
                "-crf", "23",
                "-pix_fmt", "yuv420p",
                "-vf", "vflip",
            ])
            .arg(&output_path)
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!(
                "Failed to spawn ffmpeg: {} ({})", e, crate::ffmpeg::install_hint()
            ))?;

        let ffmpeg_stdin = ffmpeg.stdin.take()
            .ok_or_else(|| "Failed to open ffmpeg stdin".to_string())?;

        Ok(Self {
            ffmpeg,
            ffmpeg_stdin,
            start_time: Instant::now(),
            frame_count: 0,
            width,
            height,
            output_path,
        })
    }

    /// How many output frames are due now: 0 when rendering faster than
    /// RECORD_FPS (skip the readback), >1 when the app hitched (duplicate the
    /// frame so time stays in sync). Capped at one second's worth.
    pub fn frames_due(&self) -> u64 {
        frames_due_at(self.start_time.elapsed().as_secs_f64(), self.frame_count)
    }

    pub fn submit_frame(&mut self, data: &[u8]) -> Result<(), String> {
        let due = self.frames_due();
        loop {
            self.ffmpeg_stdin.write_all(data)
                .map_err(|e| format!("Failed to write frame: {}", e))?;
            self.frame_count += 1;
            if self.frame_count >= due {
                break;
            }
        }
        Ok(())
    }

    pub fn elapsed(&self) -> std::time::Duration {
        self.start_time.elapsed()
    }

    pub fn finalize(mut self) -> Result<PathBuf, String> {
        drop(self.ffmpeg_stdin);
        let status = self.ffmpeg.wait()
            .map_err(|e| format!("Failed to wait for ffmpeg: {}", e))?;
        if !status.success() {
            return Err(format!("ffmpeg exited with status {}", status));
        }
        log::info!(
            "Recording finalized: {} ({} frames)",
            self.output_path.display(),
            self.frame_count
        );
        Ok(self.output_path)
    }
}

/// Output frames that should exist after `elapsed` seconds, minus those written.
fn frames_due_at(elapsed: f64, written: u64) -> u64 {
    let target = (elapsed * RECORD_FPS as f64).floor() as u64 + 1;
    target.saturating_sub(written).min(RECORD_FPS as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pacing_matches_wall_clock() {
        // 90 fps render for 7 s: written frames track 30 fps exactly.
        let mut written = 0u64;
        for i in 0..(90 * 7) {
            written += frames_due_at(i as f64 / 90.0, written);
        }
        assert!((written as i64 - 30 * 7).abs() <= 1, "wrote {written}");
        // 20 fps render: frames are duplicated to keep 30 fps of wall time.
        let mut written = 0u64;
        for i in 0..(20 * 5) {
            written += frames_due_at(i as f64 / 20.0, written);
        }
        assert!((written as i64 - 30 * 5).abs() <= 2, "wrote {written}");
    }
}
