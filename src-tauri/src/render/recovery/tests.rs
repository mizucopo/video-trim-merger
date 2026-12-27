use super::*;
use std::io::Cursor;

#[test]
fn adts_must_represent_the_original_audio_specific_config() {
    let hash = |bytes: &[u8]| {
        let mut value = String::from("SHA256:");
        for byte in Sha256::digest(bytes) {
            write!(value, "{byte:02x}").unwrap();
        }
        value
    };
    assert!(matches_adts(1, &hash(&[0x11, 0x88])));
    assert!(matches_adts(2, &hash(&[0x11, 0x90, 0, 0, 0])));
    assert!(matches_adts(2, &hash(&[0x11, 0x90, 0x56, 0xe5, 0])));
    assert!(!matches_adts(1, &hash(&[0x11, 0x90])));
    assert!(!matches_adts(2, &hash(&[0x11, 0x94])));
}

fn atom(kind: &[u8; 4], contents: &[u8]) -> Vec<u8> {
    let size = (contents.len() as u32 + 8).to_be_bytes();
    [size.as_slice(), kind, contents].concat()
}

fn table(kind: &[u8; 4], words: &[u32]) -> Vec<u8> {
    atom(
        kind,
        &words
            .iter()
            .flat_map(|n| n.to_be_bytes())
            .collect::<Vec<_>>(),
    )
}

fn track(kind: &[u8; 4], samples: Vec<u8>) -> Vec<u8> {
    let mdhd = table(b"mdhd", &[0, 0, 0, 48_000, 5 * 1024, 0]);
    let hdlr = atom(b"hdlr", &[&[0; 8][..], kind].concat());
    let minf = atom(b"minf", &atom(b"stbl", &samples));
    atom(b"trak", &atom(b"mdia", &[mdhd, hdlr, minf].concat()))
}

fn fixture() -> Cursor<Vec<u8>> {
    // Alternate 4-byte audio/video chunks. Audio samples 1 and 4 are invalid.
    let mut data = vec![0, 0, 0, 1, b'm', b'd', b'a', b't'];
    data.extend(56_u64.to_be_bytes());
    data.extend(16..56);
    let audio = track(
        b"soun",
        [
            table(b"stts", &[0, 1, 5, 1024]),
            table(b"stsc", &[0, 1, 1, 1, 1]),
            table(b"stsz", &[0, 0, 5, 4, u32::MAX, 4, 4, u32::MAX]),
            table(b"co64", &[0, 5, 0, 16, 0, 24, 0, 32, 0, 40, 0, 48]),
        ]
        .concat(),
    );
    let video = track(
        b"vide",
        [
            table(b"stsc", &[0, 2, 1, 2, 1, 2, 1, 1]),
            table(b"stsz", &[0, 0, 6, 2, 2, 4, 4, 4, 4]),
            table(b"stco", &[0, 5, 20, 28, 36, 44, 52]),
        ]
        .concat(),
    );
    data.extend(atom(b"moov", &[audio, video].concat()));
    Cursor::new(data)
}

fn replace(input: &mut Cursor<Vec<u8>>, kind: &[u8; 4], word: usize, value: u32) {
    let data = input.get_mut();
    let pos = data.windows(4).position(|tag| tag == kind).unwrap() + 4 + 4 * word;
    data[pos..pos + 4].copy_from_slice(&value.to_be_bytes());
}

#[test]
fn complete_requires_matching_media_clock_and_every_recorded_packet() {
    let mut input = fixture();
    replace(&mut input, b"stsz", 4, 4);
    replace(&mut input, b"stsz", 7, 4);
    let packets = (0..5)
        .map(|i| Packet {
            location: Some((16 + i * 8, 4)),
            pts: (i * 1024) as f64 / 48_000.,
            length: 1024. / 48_000.,
            hash: String::new(),
            key: true,
            discard: false,
            skip_samples: 0,
        })
        .collect::<Vec<_>>();
    verify_complete(&mut input, &packets).unwrap();
    assert!(verify_complete(&mut input, &packets[..4]).is_err());
    for (kind, word, value) in [
        (b"mdhd", 3, 44_100),
        (b"mdhd", 4, 5121),
        (b"stts", 3, 1025),
        (b"stsz", 4, 3),
        (b"stsz", 7, 3),
        (b"co64", 11, 47),
    ] {
        let mut bad = input.clone();
        replace(&mut bad, kind, word, value);
        assert!(
            verify_complete(&mut bad, &packets).is_err(),
            "{kind:?} {word}"
        );
    }
}

#[test]
fn uses_independent_chunk_offsets_and_stops_at_requested_end() {
    let mut input = fixture();
    let (first, packets) = samples(&mut input, 1, 4).unwrap();
    assert_eq!(first, 1);
    assert_eq!(packets.len(), 4);
    let mut recovered = Vec::new();
    for packet in &packets {
        write_adts(&mut input, &mut recovered, packet, 2).unwrap();
    }
    assert_eq!(
        recovered,
        [
            0xff, 0xf1, 0x4c, 0x80, 1, 0x7f, 0xfc, 16, 17, 18, 19, // decoder preroll
            0xff, 0xf1, 0x4c, 0x80, 1, 0x7f, 0xfc, 24, 25, 26, 27, 0xff, 0xf1, 0x4c, 0x80, 1, 0x7f,
            0xfc, 32, 33, 34, 35, 0xff, 0xf1, 0x4c, 0x80, 1, 0x7f, 0xfc, 40, 41, 42, 43,
        ]
    );
    assert!(samples(&mut input, 1, 5).is_err());
    assert!(samples(&mut input, 1, 6).is_err());
    assert!(samples(&mut input, 0, 4).is_err());
    assert!(samples(&mut input, 1, 1).is_err());
}

#[test]
fn skips_only_an_independently_delimited_oversized_chunk() {
    let size = u64::from(u32::MAX) - 6;
    let audio = |last| {
        vec![
            Chunk { offset: 8, size: 4 },
            Chunk { offset: 12, size },
            Chunk {
                offset: last,
                size: 4,
            },
        ]
    };
    let end = 12 + size;
    let (first, packets) = selected_chunks(audio(end), &[], 8..end + 4, 1, 3).unwrap();
    assert_eq!(first, 2);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].offset, end);
    assert!(selected_chunks(audio(end - 1), &[], 8..end + 4, 1, 3).is_err());
    // A cut inside the independently delimited bad packet needs only
    // silence through the cut. No later payload should be read.
    let (first, packets) = selected_chunks(audio(end), &[], 8..end + 4, 1, 2).unwrap();
    assert_eq!(first, 2);
    assert!(packets.is_empty());
    assert!(selected_chunks(audio(end - 1), &[], 8..end + 4, 1, 2).is_err());
}

#[test]
#[ignore = "requires local FFmpeg with an AAC encoder"]
fn only_accepts_a_complete_aac_frame_without_trailing_padding() {
    let encoded = media::run(media::ffmpeg().unwrap().args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "sine=r=48000:d=0.1",
        "-ac",
        "2",
        "-c:a",
        "aac",
        "-frames:a",
        "1",
        "-f",
        "adts",
        "-",
    ]))
    .unwrap();
    // FFmpeg may also flush a second packet for encoder priming.
    let length = ((usize::from(encoded[3]) & 3) << 11)
        | (usize::from(encoded[4]) << 3)
        | (usize::from(encoded[5]) >> 5);
    let mut packet = Chunk {
        offset: ADTS_HEADER as u64,
        size: (length - ADTS_HEADER) as u64,
    };
    let mut input = Cursor::new(encoded[..length].to_vec());
    assert!(verify_boundary(&mut input, &packet, 2, None).unwrap());
    input.get_mut().push(0);
    packet.size += 1;
    assert!(verify_boundary(&mut input, &packet, 2, None).is_err());
}

#[test]
fn rejects_ambiguous_timing_offsets_and_box_lengths() {
    for (kind, word, value) in [
        (b"stts", 3, 960),
        (b"stts", 2, 4),
        (b"stsc", 3, 2),
        (b"stsz", 4, 4),    // Ordinary, readable sample at the reported gap.
        (b"stsz", 4, 8192), // Too large for ADTS, but still a possible demuxer packet.
        (b"stsz", 5, 5),    // Would consume a video byte.
        (b"co64", 7, 30),   // Inside a video chunk.
        (b"co64", 7, 24),   // Same offset as the bad sample.
        (b"co64", 6, 1),    // Outside mdat.
        (b"stco", 1, u32::MAX),
    ] {
        let mut input = fixture();
        replace(&mut input, kind, word, value);
        assert!(samples(&mut input, 1, 4).is_err(), "{kind:?} {word}");
    }
    let mut input = fixture();
    input.get_mut().pop();
    assert!(samples(&mut input, 1, 4).is_err());
}
