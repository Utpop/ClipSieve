//! Container probing through ffprobe.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::error::MediaError;
use crate::proc::{run_capture, SpawnSpec};

/// Builds the ffprobe argument vector for a JSON container dump.
#[must_use]
pub fn probe_args(path: &Path) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-print_format".into(),
        "json".into(),
        "-show_format".into(),
        "-show_streams".into(),
        "-i".into(),
    ];
    args.push(path.as_os_str().to_os_string());
    args
}

/// Parses the ffprobe JSON document into the fields ClipSieve needs.
///
/// Duration comes from the container when present and falls back to the longest
/// stream. A document without any video stream is rejected.
pub fn parse_probe_json(text: &str, path: &Path) -> Result<cs_core::MediaInfo, MediaError> {
    let doc: Value = serde_json::from_str(text).map_err(|e| MediaError::Probe {
        path: path.to_path_buf(),
        detail: format!("invalid JSON: {e}"),
    })?;

    let empty: Vec<Value> = Vec::new();
    let streams = doc
        .get("streams")
        .and_then(Value::as_array)
        .unwrap_or(&empty);

    let video = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(Value::as_str) == Some("video"))
        .ok_or_else(|| MediaError::Probe {
            path: path.to_path_buf(),
            detail: "no video stream".into(),
        })?;

    let width = json_u64(video.get("width")).unwrap_or(0);
    let height = json_u64(video.get("height")).unwrap_or(0);

    let mut duration_secs = doc
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    if duration_secs <= 0.0 {
        for s in streams {
            if let Some(d) = s
                .get("duration")
                .and_then(Value::as_str)
                .and_then(|v| v.parse::<f64>().ok())
            {
                if d > duration_secs {
                    duration_secs = d;
                }
            }
        }
    }

    let fps = video
        .get("avg_frame_rate")
        .and_then(Value::as_str)
        .and_then(parse_rate)
        .or_else(|| {
            video
                .get("r_frame_rate")
                .and_then(Value::as_str)
                .and_then(parse_rate)
        });

    let codec = video
        .get("codec_name")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();

    let bitrate = doc
        .get("format")
        .and_then(|f| f.get("bit_rate"))
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| json_u64(video.get("bit_rate")));

    let has_audio = streams
        .iter()
        .any(|s| s.get("codec_type").and_then(Value::as_str) == Some("audio"));

    // A rotated phone capture stores a landscape frame plus a display matrix; reporting the
    // stored dimensions tells the user 1920x1080 for a portrait video they shot as 1080x1920.
    let rotated = video
        .get("side_data_list")
        .and_then(Value::as_array)
        .and_then(|list| {
            list.iter()
                .find_map(|d| d.get("rotation").and_then(Value::as_i64))
        })
        .is_some_and(|r| r % 180 != 0);
    let (width, height) = if rotated {
        (height, width)
    } else {
        (width, height)
    };

    if width == 0 || height == 0 {
        return Err(MediaError::Probe {
            path: path.to_path_buf(),
            detail: "video stream reports zero dimensions".into(),
        });
    }

    Ok(cs_core::MediaInfo {
        duration: Duration::from_secs_f64(duration_secs.max(0.0)),
        width: u32::try_from(width).unwrap_or(u32::MAX),
        height: u32::try_from(height).unwrap_or(u32::MAX),
        fps,
        codec,
        bitrate,
        has_audio,
    })
}

fn json_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse::<u64>().ok(),
        _ => None,
    }
}

/// Parses an ffprobe rational rate such as 30000/1001.
#[must_use]
pub fn parse_rate(text: &str) -> Option<f64> {
    let (num, den) = match text.split_once('/') {
        Some((n, d)) => (n.parse::<f64>().ok()?, d.parse::<f64>().ok()?),
        None => (text.parse::<f64>().ok()?, 1.0),
    };
    if den <= 0.0 || num <= 0.0 {
        return None;
    }
    let rate = num / den;
    // High frame rate material exists well above 240 fps (240 Hz gaming captures,
    // slow motion plates). The upper bound only exists to reject nonsense such as a
    // stream reporting 100000/1, so it sits far above any real rate.
    if (1.0..=1000.0).contains(&rate) {
        Some(rate)
    } else {
        None
    }
}

/// Runs ffprobe on a file and parses the result.
pub fn probe(
    ffprobe: &Path,
    path: &Path,
    window: Duration,
    cancel: &cs_core::CancelToken,
) -> Result<cs_core::MediaInfo, MediaError> {
    let spec =
        SpawnSpec::new(ffprobe.to_path_buf(), probe_args(path), "ffprobe").with_window(window);
    let out = run_capture(&spec, cancel)?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    parse_probe_json(&text, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "streams": [
        {"codec_type": "video", "codec_name": "h264", "width": 1920, "height": 1080,
         "avg_frame_rate": "30000/1001", "bit_rate": "5000000"},
        {"codec_type": "audio", "codec_name": "aac"}
      ],
      "format": {"duration": "3600.500000", "bit_rate": "5200000"}
    }"#;

    #[test]
    fn parses_full_document() {
        let info = parse_probe_json(SAMPLE, Path::new("x.mp4")).unwrap();
        assert_eq!(info.width, 1920);
        assert_eq!(info.height, 1080);
        assert_eq!(info.codec, "h264");
        assert!(info.has_audio);
        assert_eq!(info.bitrate, Some(5_200_000));
        let fps = info.fps.unwrap();
        assert!((fps - 29.97).abs() < 0.01);
        assert!((info.duration.as_secs_f64() - 3600.5).abs() < 1e-3);
    }

    #[test]
    fn falls_back_to_stream_duration() {
        let doc = r#"{"streams":[{"codec_type":"video","width":640,"height":360,
            "duration":"12.5"}],"format":{}}"#;
        let info = parse_probe_json(doc, Path::new("y.mp4")).unwrap();
        assert!((info.duration.as_secs_f64() - 12.5).abs() < 1e-6);
        assert!(!info.has_audio);
        assert!(info.fps.is_none());
    }

    #[test]
    fn rejects_documents_without_video() {
        let doc = r#"{"streams":[{"codec_type":"audio"}],"format":{}}"#;
        assert!(parse_probe_json(doc, Path::new("z.m4a")).is_err());
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(parse_probe_json("not json", Path::new("z.mp4")).is_err());
    }

    #[test]
    fn a_rotated_capture_reports_portrait_dimensions() {
        // A phone recording stores landscape pixels plus a rotation in the side data list;
        // the displayed size is what the user recognises.
        let doc = r#"{"streams":[{"codec_type":"video","width":1920,"height":1080,
            "side_data_list":[{"rotation":-90}]}],"format":{"duration":"10.0"}}"#;
        let info = parse_probe_json(doc, Path::new("portrait.mp4")).unwrap();
        assert_eq!((info.width, info.height), (1080, 1920));
    }

    #[test]
    fn a_half_turn_keeps_the_stored_dimensions() {
        let doc = r#"{"streams":[{"codec_type":"video","width":1920,"height":1080,
            "side_data_list":[{"rotation":180}]}],"format":{"duration":"10.0"}}"#;
        let info = parse_probe_json(doc, Path::new("flipped.mp4")).unwrap();
        assert_eq!((info.width, info.height), (1920, 1080));
    }

    #[test]
    fn high_frame_rate_material_keeps_its_rate() {
        assert!((parse_rate("300/1").unwrap() - 300.0).abs() < 1e-9);
        assert_eq!(parse_rate("100000/1"), None, "nonsense is still rejected");
    }

    #[test]
    fn rate_parsing() {
        assert!((parse_rate("25/1").unwrap() - 25.0).abs() < 1e-9);
        assert!((parse_rate("24000/1001").unwrap() - 23.976).abs() < 0.01);
        assert_eq!(parse_rate("0/0"), None);
        assert_eq!(parse_rate("0/1000"), None);
    }

    #[test]
    fn probe_args_place_input_last() {
        let args = probe_args(Path::new(r"C:\videos\a b.mp4"));
        let last = args.last().unwrap().to_string_lossy().to_string();
        assert_eq!(last, r"C:\videos\a b.mp4");
        assert!(args.iter().any(|a| a == "-show_streams"));
    }
}
