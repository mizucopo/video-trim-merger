const TIMESTAMP_TOLERANCE: f64 = 0.001;
const PROBE_ROUNDING_PER_PACKET: f64 = 0.000_001;
const MAX_TAIL_GAP: f64 = 0.100;
const MAX_TAIL_FRACTION: f64 = 0.10;

pub(crate) fn tail_padding(
    video_start: f64,
    video_end: f64,
    packets: impl IntoIterator<Item = (f64, f64, bool)>,
) -> Result<Option<f64>, &'static str> {
    const CLOCK: &str = "音声の開始時刻または途中の連続性を確認できません。";
    if !video_start.is_finite() || !video_end.is_finite() || video_end <= video_start {
        return Err(CLOCK);
    }

    let mut end = video_start;
    let mut priming = false;
    let mut content_duration = 0.0;
    let mut rounding_tolerance = TIMESTAMP_TOLERANCE;
    for (pts, duration, discard) in packets {
        let packet_end = pts + duration;
        if !pts.is_finite() || !packet_end.is_finite() || duration <= 0.0 {
            return Err(CLOCK);
        }
        if discard {
            if priming
                || end > video_start
                || pts >= video_start - TIMESTAMP_TOLERANCE
                || (packet_end - video_start).abs() > TIMESTAMP_TOLERANCE
            {
                return Err(CLOCK);
            }
            priming = true;
            continue;
        }
        if (pts - end).abs() > TIMESTAMP_TOLERANCE || packet_end <= end {
            return Err(CLOCK);
        }

        content_duration += duration;
        // Account for ffprobe's six decimal places while checking for accumulating gaps.
        rounding_tolerance += PROBE_ROUNDING_PER_PACKET;
        if (packet_end - video_start - content_duration).abs() > rounding_tolerance {
            return Err(CLOCK);
        }
        end = packet_end;
    }

    if end == video_start {
        return Err(CLOCK);
    }
    let gap = video_end - end;
    if gap.abs() <= TIMESTAMP_TOLERANCE {
        Ok(None)
    } else if gap > 0.0
        && gap
            <= MAX_TAIL_GAP.min((video_end - video_start) * MAX_TAIL_FRACTION)
                + PROBE_ROUNDING_PER_PACKET
    {
        Ok(Some(gap))
    } else {
        Err("映像と音声の長さの差が大きいか、音声が映像より長いため、末尾の補正を確認できません。")
    }
}

pub(crate) fn padding_filter(duration: f64, sample_rate: u32) -> String {
    let samples = (duration * f64::from(sample_rate)).round() as u64;
    format!("apad=whole_len={samples},atrim=end_sample={samples}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(count: u32) -> impl Iterator<Item = (f64, f64, bool)> {
        (0..count).map(|index| (f64::from(index) * 0.02, 0.02, false))
    }

    #[test]
    fn pads_a_short_tail_without_changing_the_track_clock() {
        let packets = [(-0.02, 0.02, true)].into_iter().chain(track(97));
        let gap = tail_padding(0.0, 2.0, packets).unwrap().unwrap();
        assert!((gap - 0.06).abs() < 1e-9);
        assert_eq!(
            padding_filter(2.0, 48_000),
            "apad=whole_len=96000,atrim=end_sample=96000"
        );
        assert_eq!(tail_padding(0.0, 2.0, track(100)), Ok(None));
    }

    #[test]
    fn declines_excess_audio_and_large_gaps() {
        assert!(matches!(tail_padding(0.0, 2.0, track(95)), Ok(Some(_))));
        assert!(tail_padding(0.0, 2.0, track(101)).is_err());
        assert!(tail_padding(0.0, 2.0, track(94)).is_err());
        assert!(tail_padding(0.0, 0.10, track(4)).is_err());
    }

    #[test]
    fn requires_audio_to_start_at_video_and_remain_contiguous() {
        assert!(tail_padding(0.0, 2.0, track(97).skip(1)).is_err());
        let missing_packet = track(97)
            .enumerate()
            .filter_map(|(index, packet)| (index != 25).then_some(packet));
        assert!(tail_padding(0.0, 2.0, missing_packet).is_err());
        let accumulating_gaps = (0..97).map(|index| (f64::from(index) * 0.020_5, 0.02, false));
        assert!(tail_padding(0.0, 2.0, accumulating_gaps).is_err());
        let unexpected_discard = track(97).chain([(1.94, 0.02, true)]);
        assert!(tail_padding(0.0, 2.0, unexpected_discard).is_err());
    }
}
