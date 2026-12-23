//! ALAC parts are individually trimmed to whole samples, while their video
//! boundaries can be fractional samples. Check both clocks before replacing
//! concat's timestamps, then account for every sample in the final AAC track.
use super::{Clip, Packet, Part, TICK, Track};

fn samples(seconds: f64, rate: u32) -> i64 {
    (seconds * f64::from(rate)).round() as i64
}

// stage() trims on the input sample clock before resampling. Only a
// subsequent padding_filter sets an explicit length on the output clock.
pub(super) fn trim_duration(part: &Part, clip: &Clip, track: usize) -> f64 {
    if part.duration == part.span.length()
        && matches!(part.audio[track], Track::Encode { audio_end: None })
        && let Some(rate) = clip
            .probe
            .streams
            .iter()
            .filter(|s| s["codec_type"] == "audio")
            .nth(track)
            .and_then(|s| s["sample_rate"].as_str()?.parse::<u32>().ok())
            .filter(|&rate| rate > 0)
    {
        // atrim takes integer microseconds. Convert directly so a half
        // sample (1.14 s at 11025 Hz) cannot round down in binary float.
        let micros = (part.duration * 1_000_000.).round() as u64;
        let frames = (u128::from(micros) * u128::from(rate) + 500_000) / 1_000_000;
        return frames as f64 / f64::from(rate);
    }
    part.duration
}

pub(super) fn append(
    packets: &[Packet],
    rate: u32,
    previous: i64,
    duration: f64,
    video_end: f64,
) -> Result<i64, String> {
    let mut count = 0;
    for (index, packet) in packets.iter().enumerate() {
        let pts = samples(packet.pts, rate);
        let length = samples(packet.length, rate);
        if packet.discard || packet.skip_samples != 0 || length <= 0 || pts != count {
            return Err(format!(
                "中間音声のパケット {} が不連続です（開始 {pts}、期待値 {count} サンプル）。",
                index + 1
            ));
        }
        count += length;
    }
    // Rounding the two ends of a trim independently can cost one sample.
    // Check every cumulative boundary too, even when later errors cancel.
    let expected = samples(duration, rate);
    if count == 0 || (count - expected).abs() > 1 {
        return Err(format!(
            "中間音声が {count} サンプルです（期待値 {expected}）。"
        ));
    }
    let end = previous + count;
    let delta = end as f64 / f64::from(rate) - video_end;
    if delta.abs() > TICK {
        return Err(format!("映像との累積時刻差が {delta:.6} 秒です。"));
    }
    Ok(end)
}

pub(super) fn verify(packets: &[Packet], rate: u32, expected: i64) -> Result<(), String> {
    const FRAME: i64 = 1024;
    let mut count = 0;
    for (index, packet) in packets.iter().enumerate() {
        let pts = samples(packet.pts, rate);
        let length = samples(packet.length, rate);
        if packet.discard || packet.skip_samples != 0 {
            if index == 0
                && packet.discard
                && pts == -FRAME
                && length == FRAME
                && i64::from(packet.skip_samples) == FRAME
            {
                continue;
            }
            return Err(format!(
                "パケット {} の先行音声の破棄指定が不正です。",
                index + 1
            ));
        }
        if pts != count {
            return Err(format!(
                "パケット {} の開始が {pts} サンプルです（期待値 {count}）。",
                index + 1
            ));
        }
        // parse_packets already removes confirmed end padding. No other
        // packet may be shortened, even by a single sample.
        if !(1..=FRAME).contains(&length) || (index + 1 < packets.len() && length != FRAME) {
            return Err(format!(
                "パケット {} の長さが {length} サンプルです（通常 {FRAME}、末尾のみ短縮可）。",
                index + 1
            ));
        }
        count += length;
    }
    if count != expected || count == 0 {
        return Err(format!(
            "合計が {count} サンプルです（期待値 {expected}）。"
        ));
    }
    Ok(())
}
