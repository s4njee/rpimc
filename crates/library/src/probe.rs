//! What a video file holds, from ffprobe: enough to route playback (HDR or
//! not, the exact frame rate for mode matching) and to describe it in the UI.

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;
use ts_rs::TS;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, TS)]
#[ts(export)]
pub struct Probe {
    pub duration_s: Option<f64>,
    pub video: Option<VideoStream>,
    pub audio: Vec<AudioStream>,
    pub subtitles: Vec<SubtitleStream>,
    pub chapters: u32,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, TS)]
#[ts(export)]
pub struct VideoStream {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// Exact rate as a fraction, e.g. 24000/1001, for display-mode matching.
    pub fps_num: u32,
    pub fps_den: u32,
    pub bit_depth: u8,
    /// "hdr10", "hlg" or a Dolby Vision profile. "dv8" has an HDR10 base,
    /// "dv8.2" an SDR base and "dv8.4" an HLG base. None for plain SDR.
    pub hdr: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, TS)]
#[ts(export)]
pub struct AudioStream {
    pub codec: String,
    pub channels: u32,
    pub language: Option<String>,
    pub default: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, TS)]
#[ts(export)]
pub struct SubtitleStream {
    pub codec: String,
    pub language: Option<String>,
    pub forced: bool,
}

impl VideoStream {
    pub fn fps(&self) -> f64 {
        if self.fps_den == 0 {
            0.0
        } else {
            self.fps_num as f64 / self.fps_den as f64
        }
    }
}

/// Runs ffprobe on `path`. When the container carries no colour transfer
/// (some MKV and TS muxes), the first frame is read too: HDR10 and HLG are
/// signalled in the bitstream either way.
pub async fn probe(ffprobe: &str, path: &Path) -> Result<Probe> {
    let main = run(
        ffprobe,
        &["-show_format", "-show_streams", "-show_chapters"],
        path,
    )
    .await?;
    let mut probe = parse(&main)?;
    if let Some(video) = probe
        .video
        .as_mut()
        .filter(|v| v.hdr.is_none() && v.bit_depth >= 10)
    {
        let frame = run(
            ffprobe,
            &[
                "-select_streams",
                "v:0",
                "-read_intervals",
                "%+#1",
                "-show_frames",
                "-show_entries",
                "frame=color_transfer,side_data_list",
            ],
            path,
        )
        .await?;
        video.hdr = frame_hdr(&frame);
    }
    Ok(probe)
}

async fn run(ffprobe: &str, args: &[&str], path: &Path) -> Result<Value> {
    let command = Command::new(ffprobe)
        .args(["-v", "error", "-print_format", "json"])
        .args(args)
        .arg(path)
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(std::time::Duration::from_secs(25), command)
        .await
        .context("ffprobe timed out")?
        .with_context(|| format!("running {ffprobe}"))?;
    if !out.status.success() {
        bail!(
            "{ffprobe} failed on {}: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    serde_json::from_slice(&out.stdout).context("ffprobe printed invalid JSON")
}

fn hdr_from_transfer(transfer: Option<&str>) -> Option<String> {
    match transfer? {
        "smpte2084" => Some("hdr10".into()),
        "arib-std-b67" => Some("hlg".into()),
        _ => None,
    }
}

fn hdr_from_stream(stream: &Value) -> Option<String> {
    let transfer = stream["color_transfer"].as_str();
    let dovi = stream["side_data_list"].as_array().and_then(|entries| {
        entries
            .iter()
            .find(|entry| entry["side_data_type"] == "DOVI configuration record")
    });
    match dovi.and_then(|entry| entry["dv_profile"].as_u64()) {
        Some(8) => {
            let compatibility =
                dovi.and_then(|entry| entry["dv_bl_signal_compatibility_id"].as_u64());
            Some(match (compatibility, transfer) {
                (Some(2), _) | (None, Some("bt709")) => "dv8.2".into(),
                (Some(4), _) | (None, Some("arib-std-b67")) => "dv8.4".into(),
                _ => "dv8".into(),
            })
        }
        Some(profile) => Some(format!("dv{profile}")),
        None => hdr_from_transfer(transfer),
    }
}

fn frame_hdr(frames: &Value) -> Option<String> {
    hdr_from_stream(frames["frames"].get(0)?)
}

fn rate(text: Option<&str>) -> (u32, u32) {
    let Some((n, d)) = text.and_then(|t| t.split_once('/')) else {
        return (0, 1);
    };
    (n.parse().unwrap_or(0), d.parse().unwrap_or(1))
}

fn bit_depth(stream: &Value) -> u8 {
    if let Some(bits) = stream["bits_per_raw_sample"]
        .as_str()
        .and_then(|b| b.parse().ok())
    {
        return bits;
    }
    let pix_fmt = stream["pix_fmt"].as_str().unwrap_or("");
    if pix_fmt.contains("12") {
        12
    } else if pix_fmt.contains("10") {
        10
    } else {
        8
    }
}

fn language(stream: &Value) -> Option<String> {
    stream["tags"]["language"]
        .as_str()
        .filter(|l| *l != "und")
        .map(str::to_owned)
}

/// Reduces ffprobe's `-show_format -show_streams -show_chapters` JSON.
pub fn parse(json: &Value) -> Result<Probe> {
    let streams = json["streams"]
        .as_array()
        .context("ffprobe output has no streams")?;
    let mut probe = Probe {
        duration_s: json["format"]["duration"]
            .as_str()
            .and_then(|d| d.parse().ok()),
        chapters: json["chapters"].as_array().map_or(0, |c| c.len() as u32),
        ..Default::default()
    };
    for s in streams {
        let codec = s["codec_name"].as_str().unwrap_or("").to_owned();
        match s["codec_type"].as_str() {
            // Attached pictures (cover art) are "video" streams too.
            Some("video") if probe.video.is_none() && s["disposition"]["attached_pic"] != 1 => {
                // r_frame_rate is the stream's nominal rate; avg can wander.
                let (fps_num, fps_den) =
                    rate(s["r_frame_rate"].as_str().or(s["avg_frame_rate"].as_str()));
                probe.video = Some(VideoStream {
                    codec,
                    width: s["width"].as_u64().unwrap_or(0) as u32,
                    height: s["height"].as_u64().unwrap_or(0) as u32,
                    fps_num,
                    fps_den,
                    bit_depth: bit_depth(s),
                    hdr: hdr_from_stream(s),
                });
            }
            Some("audio") => probe.audio.push(AudioStream {
                codec,
                channels: s["channels"].as_u64().unwrap_or(0) as u32,
                language: language(s),
                default: s["disposition"]["default"] == 1,
            }),
            Some("subtitle") => probe.subtitles.push(SubtitleStream {
                codec,
                language: language(s),
                forced: s["disposition"]["forced"] == 1,
            }),
            _ => {}
        }
    }
    Ok(probe)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn sdr_h264() {
        let p = parse(&fixture("ffprobe-1080p60_h264.json")).unwrap();
        let v = p.video.unwrap();
        assert_eq!(
            (v.codec.as_str(), v.width, v.height, v.bit_depth),
            ("h264", 1920, 1080, 8)
        );
        assert_eq!((v.fps_num, v.fps_den), (60, 1));
        assert_eq!(v.hdr, None);
        assert_eq!(p.audio.len(), 1);
        assert!((p.duration_s.unwrap() - 30.0).abs() < 0.1);
    }

    #[test]
    fn hdr_only_in_the_bitstream_needs_the_frame() {
        let p = parse(&fixture("ffprobe-2160p25_hevc10_hdr10.json")).unwrap();
        let v = p.video.unwrap();
        assert_eq!((v.codec.as_str(), v.bit_depth, v.fps()), ("hevc", 10, 25.0));
        assert_eq!(v.hdr, None, "this mux has no container colour tags");
        assert_eq!(
            frame_hdr(&fixture("ffprobe-frame-2160p25_hevc10_hdr10.json")),
            Some("hdr10".into())
        );
    }

    #[test]
    fn transfer_and_dolby_vision() {
        let stream = serde_json::json!({
            "streams": [{
                "codec_type": "video", "codec_name": "hevc", "width": 3840, "height": 2160,
                "r_frame_rate": "24000/1001", "pix_fmt": "yuv420p10le", "color_transfer": "smpte2084",
                "side_data_list": [{"side_data_type": "DOVI configuration record", "dv_profile": 8}]
            }],
            "format": {"duration": "7200.5"}
        });
        let v = parse(&stream).unwrap().video.unwrap();
        assert_eq!(v.hdr.as_deref(), Some("dv8"));
        assert!((v.fps() - 23.976).abs() < 0.001);
        assert_eq!(
            hdr_from_transfer(Some("arib-std-b67")).as_deref(),
            Some("hlg")
        );
    }

    #[test]
    fn dolby_vision_profile_eight_uses_the_advertised_base_layer() {
        for (compatibility, expected) in [(1, "dv8"), (2, "dv8.2"), (4, "dv8.4")] {
            let stream = serde_json::json!({
                "color_transfer": "smpte2084",
                "side_data_list": [{
                    "side_data_type": "DOVI configuration record",
                    "dv_profile": 8,
                    "dv_bl_signal_compatibility_id": compatibility,
                }],
            });
            assert_eq!(hdr_from_stream(&stream).as_deref(), Some(expected));
        }
    }
}
