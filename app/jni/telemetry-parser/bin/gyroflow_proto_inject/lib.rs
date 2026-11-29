#![allow(static_mut_refs)]
// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright © 2026 Adrian <adrian.eddy at gmail>
//
// gyroflow_proto_inject — mux Gyroflow protobuf telemetry into an MP4 as a
// `data` stream, tagged so that telemetry-parser's
// `gyroflow::binary::GyroflowProtobuf` detects and parses it back.
//
// The telemetry may be given in either representation — a .jsonl stream or a
// folder of per-frame .bin protobufs — since both carry the same
// `gyroflow.proto::Main` messages. Source video is stream-copied; nothing is
// re-encoded.

use std::collections::HashMap;
use std::path::{ Path, PathBuf };

use prost::Message;
use telemetry_parser::gyroflow::gyroflow_proto as proto;
use telemetry_parser::gyroflow::proto_json;

use ffmpeg_next::{ ffi, format, media, format::context::StreamIo, Dictionary, Packet, Rational };
use std::os::fd::FromRawFd;

/** gyroflow_proto_inject

Mux Gyroflow protobuf telemetry into an MP4 metadata track. Telemetry is either
a .jsonl stream or a folder of per-frame .bin protobufs; the video is
stream-copied from --video.
*/
use jni::JNIEnv;
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jstring};

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_inject(
    mut env: JNIEnv,
    _class: JClass,
    telemetry: JString,
    video: JString,
    output: JString,
) -> jboolean {
    let t: String = match env.get_string(&telemetry) { Ok(v) => v.into(), Err(_) => return 0 };
    let v: String = match env.get_string(&video) { Ok(v) => v.into(), Err(_) => return 0 };
    let o: String = match env.get_string(&output) { Ok(v) => v.into(), Err(_) => return 0 };
    let messages = match load_messages(Path::new(&t)) {
        Ok(m) => m,
        Err(e) => { log::error!("{e}"); return 0; }
    };
    let (payloads, frame_pts_us, frame_dur_us) = match build_packets(&messages) {
        Ok(x) => x,
        Err(e) => { log::error!("{e}"); return 0; }
    };
    match mux_with_ffmpeg_next(Path::new(&v), Path::new(&o), &payloads, &frame_pts_us, &frame_dur_us) {
        Ok(()) => 1,
        Err(e) => { log::error!("ffmpeg mux failed: {e}"); 0 }
    }
}

/// Reads the messages from whichever representation was handed to us.
fn load_messages(path: &Path) -> std::io::Result<Vec<proto::Main>> {
    if path.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl")) {
        let reader = std::io::BufReader::with_capacity(256 * 1024, std::fs::File::open(path)?);
        return Ok(proto_json::MessageReader::new(reader).collect());
    }

    // `frame_NNNNNN.bin` is zero-padded, so a lexicographic sort is frame order.
    let mut files: Vec<PathBuf> = if path.is_file() {
        vec![path.to_path_buf()]
    } else {
        std::fs::read_dir(path)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("bin")))
            .collect()
    };
    files.sort();

    let mut out = Vec::with_capacity(files.len());
    for file in &files {
        let buf = std::fs::read(file)?;
        match proto::Main::decode(buf.as_slice()) {
            Ok(main) => out.push(main),
            Err(e) => log::warn!("Skipping {}: not a Gyroflow protobuf message: {e}", file.display()),
        }
    }
    Ok(out)
}

/// Encodes each message and gives it the presentation time the video frame it
/// describes will have.
///
/// The metadata track's timeline has to be the *video's*, not the camera clock
/// the messages carry: the reader recovers the offset between the two as
/// `FirstFrameTimestamp = start_timestamp_us - packet PTS`, which is what
/// gyroflow adds back onto a video timestamp to land on the camera clock. So the
/// PTS here is the ideal CFR position of the frame — frame index over the header
/// frame rate — and each frame's own clock jitter survives in the difference,
/// exactly as it does when the same messages are read from JSONL.
fn build_packets(messages: &[proto::Main]) -> std::io::Result<(Vec<Vec<u8>>, Vec<i64>, Vec<i64>)> {
    // Same frame rate and same frame-index derivation the JSONL reader uses, so
    // a clip muxed here and the JSONL it came from land on identical timestamps.
    let clip = messages.iter().find_map(|m| m.header.as_ref()?.clip.as_ref());
    let fps = telemetry_parser::gyroflow::file_frame_rate(clip);
    if fps <= 0.0 {
        return Err(std::io::Error::other(
            "the telemetry header carries no frame rate, so per-frame presentation times can't be derived"
        ));
    }

    let mut payloads = Vec::with_capacity(messages.len());
    let mut pts_us   = Vec::with_capacity(messages.len());
    let mut dur_us   = Vec::with_capacity(messages.len());

    // Held to the clip's length like the JSONL reader's, so a broken frame number lands where it does there
    let mut frame_index = telemetry_parser::gyroflow::FrameIndex::new(telemetry_parser::gyroflow::clip_frames(clip));
    let mut pending_header: Option<proto::Header> = None;

    for main in messages {
        // A header-only message — the natural first line of a JSONL stream — has
        // no frame of its own to be timed against. Carry its header onto the next
        // message that does have one, which is where the binary stream puts it,
        // rather than emitting a packet with no frame.
        let Some(ref frame) = main.frame else {
            if main.header.is_some() { pending_header = main.header.clone(); }
            continue;
        };
        let index = frame_index.index_of(frame) as f64;

        let mut buf = Vec::with_capacity(main.encoded_len());
        match pending_header.take() {
            // Clones at most once per stream, on the frame that adopts the header.
            Some(header) if main.header.is_none() => {
                let mut main = main.clone();
                main.header = Some(header);
                main.encode(&mut buf).map_err(std::io::Error::other)?;
            }
            _ => main.encode(&mut buf).map_err(std::io::Error::other)?,
        }
        payloads.push(buf);
        pts_us.push((index * 1_000_000.0 / fps).round() as i64);
        dur_us.push((1_000_000.0 / fps).round() as i64);
    }

    Ok((payloads, pts_us, dur_us))
}

// ---------------------------------------------------------------------------
// libavformat (ffmpeg-next) mux
// ---------------------------------------------------------------------------

/// Programmatic mux. Stream-copies every video & audio track from the source
/// MP4 and adds one `data` stream that carries our per-frame protobufs as
/// timestamped packets. We can't go through the ffmpeg CLI's concat demuxer
/// because it requires format-recognized inputs (raw protobuf bytes aren't
/// recognized — that's what the user hit with "Impossible to open
/// frame_000001.bin"). With libavformat we just create a `data` stream
/// (codec_type=AVMEDIA_TYPE_DATA, codec_id=AV_CODEC_ID_BIN_DATA) and feed
/// each frame as its own AVPacket with explicit PTS / DTS / duration.
///
/// Implementation closely mirrors the proven C++ reference at
/// https://github.com/5337-tyree/my-test-protobuf-convert: we mutate each
/// stream's `codecpar` in place via raw FFI (the wrapper's
/// `set_parameters` ↔ `parameters().as_mut_ptr()` round-trip went through
/// avcodec_parameters_copy with subtle wrapper-ownership semantics that
/// were producing an stsd with no sample entry — "invalid size 0 in stsd"
/// at demux). We also leave `codec_tag` unset on the data stream and let
/// the MOV muxer auto-resolve it via `ff_codec_movdata_tags` (which maps
/// AV_CODEC_ID_BIN_DATA → 'gpmd', dispatching to mov_write_gpmd_tag and
/// producing a valid 17-byte SampleEntry).
fn mux_with_ffmpeg_next(
    input_path: &Path,
    output_path: &Path,
    payloads: &[Vec<u8>],
    frame_pts_us: &[i64],
    frame_dur_us: &[i64],
) -> Result<(), ffmpeg_next::Error> {
    use ffmpeg_next::ffi;

    ffmpeg_next::init()?;

    let mut ictx = format::input(&input_path.to_path_buf())?;
    let mut octx = format::output(&output_path.to_path_buf())?;

    // ---- Map the source's video stream to the output ---------------------
    // We deliberately stream-copy ONLY video, mirroring the proven C++
    // reference at https://github.com/5337-tyree/my-test-protobuf-convert.
    // Audio is skipped because:
    //   * In ffmpeg 8.x the MP4 muxer rejects audio streams whose
    //     `ch_layout.order` is UNSPEC (the demuxer often produces this for
    //     AAC sourced from Sony MP4s), with "unsupported channel layout 2
    //     channels". Working around it requires per-codec layout fixups
    //     and isn't germane to this tool's goal: emit a valid MP4 carrying
    //     the gyroflow protobuf telemetry track for round-trip testing.
    //   * The point of this tool is gyro/IMU round-trip; if the user wants
    //     audio in the output they can mux it in separately.
    let mut stream_map: HashMap<usize, usize> = HashMap::new();
    let in_stream_descs: Vec<(usize, *const ffi::AVCodecParameters, ffi::AVRational, media::Type)> = ictx
        .streams()
        .map(|s| unsafe {
            let par = (*s.as_ptr()).codecpar as *const ffi::AVCodecParameters;
            let tb  = (*s.as_ptr()).time_base;
            (s.index(), par, tb, s.parameters().medium())
        })
        .collect();
    for (src_idx, src_par, src_tb, medium) in &in_stream_descs {
        // Stream-copy audio too. The AAC bytes come from Android MediaCodec and
        // must not be re-encoded here.
        if *medium != media::Type::Video && *medium != media::Type::Audio { continue; }
        let dst_idx = unsafe {
            let octx_ptr = octx.as_mut_ptr();
            let new_stream = ffi::avformat_new_stream(octx_ptr, std::ptr::null());
            if new_stream.is_null() {
                return Err(ffmpeg_next::Error::Unknown);
            }
            let ret = ffi::avcodec_parameters_copy((*new_stream).codecpar, *src_par);
            if ret < 0 { return Err(ffmpeg_next::Error::from(ret)); }
            // Keep the source video tag (hvc1) so Android players still find
            // VPS/SPS/PPS in the sample entry. Data/audio tags stay auto.
            if *medium == media::Type::Video {
                (*(*new_stream).codecpar).codec_tag = (*(*src_par)).codec_tag;
            } else {
                (*(*new_stream).codecpar).codec_tag = 0;
            }
            (*new_stream).time_base = *src_tb;
            (*new_stream).id = (*octx_ptr).nb_streams as i32 - 1;
            (*new_stream).index as usize
        };
        stream_map.insert(*src_idx, dst_idx);
    }
    drop(in_stream_descs);

    // ---- Add the protobuf metadata `data` stream --------------------------
    // Time base 1/1_000_000 → PTS values are microseconds, matching the
    // values we computed in Phase 1 from `info.timestamp_ms * 1000`.
    //
    // We do NOT set codec_tag explicitly. The MOV muxer's
    // `ff_codec_movdata_tags` table maps AV_CODEC_ID_BIN_DATA → 'gpmd',
    // and `mov_init` writes that into `par->codec_tag` during write_header.
    // Then `mov_write_stsd_tag` dispatches on codec_tag=='gpmd' to
    // `mov_write_gpmd_tag` which emits the proper 17-byte SampleEntry.
    // (Setting codec_tag manually here ALSO works in principle, but the
    // C++ reference at 5337-tyree/my-test-protobuf-convert proves the
    // implicit path produces a valid file, so we use it.)
    //
    // Setting handler_name="GyroflowTelemetry" matches the reference and
    // makes the track easier to identify in `ffprobe`.
    let metadata_idx = unsafe {
        let octx_ptr = octx.as_mut_ptr();
        let new_stream = ffi::avformat_new_stream(octx_ptr, std::ptr::null());
        if new_stream.is_null() {
            return Err(ffmpeg_next::Error::Unknown);
        }
        let codecpar = (*new_stream).codecpar;
        (*codecpar).codec_type = ffi::AVMediaType::AVMEDIA_TYPE_DATA;
        (*codecpar).codec_id   = ffi::AVCodecID::AV_CODEC_ID_BIN_DATA;
        // codec_tag intentionally left 0 — see comment above.
        (*new_stream).time_base = ffi::AVRational { num: 1, den: 1_000_000 };
        (*new_stream).id        = (*octx_ptr).nb_streams as i32 - 1;

        let key  = std::ffi::CString::new("handler_name").unwrap();
        let name = std::ffi::CString::new("XREAL IMU").unwrap();
        ffi::av_dict_set(
            &mut (*new_stream).metadata,
            key.as_ptr(),
            name.as_ptr(),
            0,
        );

        (*new_stream).index as usize
    };

    octx.write_header()?;

    // Snapshot the per-output-stream timebases up front so we don't need to
    // borrow octx immutably inside the packet loop (which holds an
    // implicit &mut on octx via write_interleaved).
    let out_tb: HashMap<usize, Rational> = octx.streams()
        .map(|s| (s.index(), s.time_base()))
        .collect();
    let metadata_tb = out_tb.get(&metadata_idx).copied()
        .unwrap_or(Rational::new(1, 1_000_000));
    let metadata_src_tb = Rational::new(1, 1_000_000);

    // Each message → one AVPacket. PTS/DTS/duration are computed in source
    // microseconds, then rescaled to whatever time_base the muxer actually wrote
    // into the data stream (MOV may rewrite the timescale at write_header time,
    // so trusting our pre-header 1_000_000 is unsafe).
    let write_metadata = |octx: &mut format::context::Output, i: usize| -> Result<(), ffmpeg_next::Error> {
        let mut pkt = Packet::copy(&payloads[i]);
        pkt.set_stream(metadata_idx);
        pkt.set_pts(Some(frame_pts_us[i]));
        pkt.set_dts(Some(frame_pts_us[i]));
        pkt.set_duration(frame_dur_us[i]);
        pkt.set_position(-1);
        pkt.set_flags(ffmpeg_next::packet::Flags::KEY);
        pkt.rescale_ts(metadata_src_tb, metadata_tb);
        pkt.write_interleaved(octx)
    };

    // ---- Copy source packets, merging the metadata in by timestamp ----
    // Writing every video packet and only then the metadata would hand the
    // interleaver a whole stream that is already in the past, and it would land
    // the telemetry wherever it happened to flush — in a long clip, more than
    // half way into the file. Emitting each metadata packet when the video
    // reaches its timestamp keeps the samples in timeline order, which is both
    // what demuxers expect and what keeps the telemetry near the start of the
    // file, where format detection looks for it.
    let mut next_metadata = 0usize;
    for (in_stream, mut packet) in ictx.packets() {
        if let Some(&dst_idx) = stream_map.get(&in_stream.index()) {
            let in_tb  = in_stream.time_base();
            let dst_tb = out_tb.get(&dst_idx).copied().unwrap_or(in_tb);

            // A packet with no timestamp at all says nothing about where we are
            // on the timeline, so it advances the metadata stream by nothing —
            // treating it as +∞ would flush every remaining telemetry packet at
            // once, which is exactly the lump this interleaving exists to avoid.
            let packet_us = packet.dts().or_else(|| packet.pts()).map(|t| {
                t as f64 * in_tb.numerator() as f64 / in_tb.denominator() as f64 * 1_000_000.0
            });
            if let Some(packet_us) = packet_us {
                while next_metadata < payloads.len() && (frame_pts_us[next_metadata] as f64) <= packet_us {
                    write_metadata(&mut octx, next_metadata)?;
                    next_metadata += 1;
                }
            }

            packet.rescale_ts(in_tb, dst_tb);
            packet.set_stream(dst_idx);
            packet.set_position(-1);
            packet.write_interleaved(&mut octx)?;
        }
    }
    // Anything past the end of the video — a telemetry stream longer than the
    // clip it was paired with.
    while next_metadata < payloads.len() {
        write_metadata(&mut octx, next_metadata)?;
        next_metadata += 1;
    }

    octx.write_trailer()?;
    Ok(())
}


static MUX_STAGE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn mux_raw_files(hevc: &Path, aac: &Path, output: &Path, output_fd: Option<std::os::fd::RawFd>,
                 payloads: &[Vec<u8>], frame_pts_us: &[i64], frame_dur_us: &[i64]
) -> Result<(), ffmpeg_next::Error> {
    use ffmpeg_next::{format, ffi, Dictionary, Packet, Rational};
use ffmpeg_next::packet::Mut as _;
    ffmpeg_next::init()?;

    let mut hopts = Dictionary::new();
    hopts.set("format", "hevc");
    let mut hctx = format::input_with_dictionary(hevc, hopts)?;
    let mut aopts = Dictionary::new();
    aopts.set("format", "aac");
    let mut actx = format::input_with_dictionary(aac, aopts)?;
    let mut octx = match output_fd {
        Some(fd) => {
            let file = unsafe { std::fs::File::from_raw_fd(fd) };
            let io = StreamIo::from_write_seek(file)?;
            format::output_to_stream(io, Some("recording.mp4"), Some("mp4"))?
        }
        None => format::output(output)?,
    };

    let add_stream = |octx: &mut format::context::Output,
                      par: *const ffi::AVCodecParameters,
                      tb: ffi::AVRational| -> Result<usize, ffmpeg_next::Error> {
        unsafe {
            let op = octx.as_mut_ptr();
            let ns = ffi::avformat_new_stream(op, std::ptr::null());
            if ns.is_null() { return Err(ffmpeg_next::Error::Unknown); }
            let r = ffi::avcodec_parameters_copy((*ns).codecpar, par);
            if r < 0 { return Err(ffmpeg_next::Error::from(r)); }
            (*(*ns).codecpar).codec_tag = 0;
            (*ns).time_base = tb;
            (*ns).id = (*op).nb_streams as i32 - 1;
            Ok((*ns).index as usize)
        }
    };

    let hstream = hctx.streams().next().ok_or(ffmpeg_next::Error::Unknown)?;
    let video_src_tb = hstream.time_base();
    let video_par = unsafe { (*hstream.as_ptr()).codecpar as *const ffi::AVCodecParameters };
    let video_idx = add_stream(&mut octx, video_par, video_src_tb.into())?;

    let astream = actx.streams().next().ok_or(ffmpeg_next::Error::Unknown)?;
    let audio_src_tb = astream.time_base();
    let audio_par = unsafe { (*astream.as_ptr()).codecpar as *const ffi::AVCodecParameters };
    let audio_idx = add_stream(&mut octx, audio_par, audio_src_tb.into())?;

    let metadata_idx = unsafe {
        let op = octx.as_mut_ptr();
        let ns = ffi::avformat_new_stream(op, std::ptr::null());
        if ns.is_null() { return Err(ffmpeg_next::Error::Unknown); }
        let par = (*ns).codecpar;
        (*par).codec_type = ffi::AVMediaType::AVMEDIA_TYPE_DATA;
        (*par).codec_id = ffi::AVCodecID::AV_CODEC_ID_BIN_DATA;
        (*ns).time_base = ffi::AVRational { num: 1, den: 1_000_000 };
        (*ns).id = (*op).nb_streams as i32 - 1;
        let key = std::ffi::CString::new("handler_name").unwrap();
        let name = std::ffi::CString::new("XREAL IMU").unwrap();
        ffi::av_dict_set(&mut (*ns).metadata, key.as_ptr(), name.as_ptr(), 0);
        (*ns).index as usize
    };

    // Android players need hvc1 (parameter sets in the sample entry).
    unsafe {
        let par = (*octx.streams().nth(video_idx).unwrap().as_ptr()).codecpar;
        (*par).codec_tag = u32::from_le_bytes(*b"hvc1");
    }
    // Write fragments as we go so an interrupted recording stays playable.
    MUX_STAGE.store(1, std::sync::atomic::Ordering::Relaxed);
    let mut hopts = Dictionary::new();
    hopts.set("movflags", "+faststart");
    octx.write_header_with(hopts)?;

    let out_tb: HashMap<usize, Rational> = octx.streams()
        .map(|st| (st.index(), st.time_base())).collect();
    let metadata_tb = out_tb.get(&metadata_idx).copied()
        .unwrap_or(Rational::new(1, 1_000_000));
    let src_meta_tb = Rational::new(1, 1_000_000);
    let write_metadata = |octx: &mut format::context::Output, i: usize| {
        MUX_STAGE.store(2, std::sync::atomic::Ordering::Relaxed);
        let mut pkt = Packet::copy(&payloads[i]);
        pkt.set_stream(metadata_idx);
        pkt.set_pts(Some(frame_pts_us[i]));
        pkt.set_dts(Some(frame_pts_us[i]));
        pkt.set_duration(frame_dur_us[i]);
        pkt.set_position(-1);
        pkt.set_flags(ffmpeg_next::packet::Flags::KEY);
        pkt.rescale_ts(src_meta_tb, metadata_tb);
        pkt.write_interleaved(octx)
    };

    let mut next_metadata = 0usize;
    let src_us_tb = Rational::new(1, 1_000_000);

    // AAC is the authoritative clock. Raw HEVC and raw AAC carry no usable
    // timestamps, and the Java caller's frame rate can disagree with the real
    // camera stream (TcpSource reports 30 even on a 60 fps stream). Derive the
    // clip length from AAC frames and stretch the video onto it, so all three
    // tracks share one timeline.
    let mut audio_bsf: *mut ffi::AVBSFContext = unsafe {
        let name = std::ffi::CString::new("aac_adtstoasc").unwrap();
        let filter = ffi::av_bsf_get_by_name(name.as_ptr());
        if filter.is_null() { return Err(ffmpeg_next::Error::Unknown); }
        let mut ctx: *mut ffi::AVBSFContext = std::ptr::null_mut();
        let r = ffi::av_bsf_alloc(filter, &mut ctx);
        if r < 0 { return Err(ffmpeg_next::Error::from(r)); }
        let r = ffi::avcodec_parameters_copy((*ctx).par_in, audio_par);
        if r < 0 { ffi::av_bsf_free(&mut ctx); return Err(ffmpeg_next::Error::from(r)); }
        let r = ffi::av_bsf_init(ctx);
        if r < 0 { ffi::av_bsf_free(&mut ctx); return Err(ffmpeg_next::Error::from(r)); }
        ctx
    };
    let sample_rate = unsafe { (*audio_par).sample_rate } as i64;
    let audio_step_us = if sample_rate > 0 {
        1024 * 1_000_000 / sample_rate
    } else { 21_333 };
    let mut audio_pts_us = 0i64;
    let mut audio_packets = Vec::new();
    for (_, mut packet) in actx.packets() {
        let dst_tb = out_tb.get(&audio_idx).copied().unwrap_or(audio_src_tb);
        let ptr = packet.as_mut_ptr();
        let r = unsafe { ffi::av_bsf_send_packet(audio_bsf, ptr) };
        if r < 0 { return Err(ffmpeg_next::Error::from(r)); }
        let r = unsafe { ffi::av_bsf_receive_packet(audio_bsf, ptr) };
        if r < 0 { return Err(ffmpeg_next::Error::from(r)); }
        packet.set_pts(Some(audio_pts_us));
        packet.set_dts(Some(audio_pts_us));
        packet.set_duration(audio_step_us);
        packet.rescale_ts(src_us_tb, dst_tb);
        packet.set_stream(audio_idx);
        packet.set_position(-1);
        audio_packets.push(packet);
        audio_pts_us += audio_step_us;
    }
    let audio_total_us = audio_pts_us;
    unsafe { ffi::av_bsf_free(&mut audio_bsf); }

    // Count access units with a second demuxer; loading a long HEVC sidecar
    // into memory caused OOM during recovery, so only count here.
    let video_frame_count = {
        let mut d = Dictionary::new();
        d.set("format", "hevc");
        let mut c = format::input_with_dictionary(hevc, d)?;
        c.packets().count() as i64
    };
    let video_step_us = if video_frame_count > 0 && audio_total_us > 0 {
        audio_total_us / video_frame_count
    } else {
        frame_dur_us.first().copied().unwrap_or(33_333)
    };
    let mut video_pts_us = 0i64;
    for (_, mut packet) in hctx.packets() {
        let dst_tb = out_tb.get(&video_idx).copied().unwrap_or(video_src_tb);
        while next_metadata < payloads.len()
                && frame_pts_us[next_metadata] <= video_pts_us {
            write_metadata(&mut octx, next_metadata)?;
            next_metadata += 1;
        }
        packet.set_pts(Some(video_pts_us));
        packet.set_dts(Some(video_pts_us));
        packet.set_duration(video_step_us);
        packet.rescale_ts(src_us_tb, dst_tb);
        packet.set_stream(video_idx);
        packet.set_position(-1);
        MUX_STAGE.store(3, std::sync::atomic::Ordering::Relaxed);
        packet.write_interleaved(&mut octx)?;
        video_pts_us += video_step_us;
    }
    for mut packet in audio_packets {
        MUX_STAGE.store(4, std::sync::atomic::Ordering::Relaxed);
        let ptr = ffmpeg_next::packet::Mut::as_mut_ptr(&mut packet);
        let r = unsafe { ffi::av_interleaved_write_frame(octx.as_mut_ptr(), ptr) };
        if r < 0 { return Err(ffmpeg_next::Error::from(r)); }
    }
    while next_metadata < payloads.len() {
        write_metadata(&mut octx, next_metadata)?;
        next_metadata += 1;
    }
    MUX_STAGE.store(5, std::sync::atomic::Ordering::Relaxed);
    octx.write_trailer()?;
    MUX_STAGE.store(6, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}


#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_muxRaw(
    mut env: JNIEnv,
    _class: JClass,
    hevc: JString,
    aac: JString,
    telemetry: JString,
    output: JString,
) -> jstring {
    let h: String = match env.get_string(&hevc) { Ok(v) => v.into(), Err(_) => return std::ptr::null_mut() };
    let a: String = match env.get_string(&aac) { Ok(v) => v.into(), Err(_) => return std::ptr::null_mut() };
    let t: String = match env.get_string(&telemetry) { Ok(v) => v.into(), Err(_) => return std::ptr::null_mut() };
    let o: String = match env.get_string(&output) { Ok(v) => v.into(), Err(_) => return std::ptr::null_mut() };
    let messages = match load_messages(Path::new(&t)) {
        Ok(m) => m,
        Err(e) => { log::error!("{e}"); return std::ptr::null_mut(); }
    };
    let (payloads, pts, dur) = match build_packets(&messages) {
        Ok(x) => x,
        Err(e) => { log::error!("{e}"); return std::ptr::null_mut(); }
    };
    match mux_raw_files(Path::new(&h), Path::new(&a), Path::new(&o), None, &payloads, &pts, &dur) {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => {
            log::error!("ffmpeg mux failed: {e}");
            match env.new_string(format!("mux: {e} (stage={})",
                    MUX_STAGE.load(std::sync::atomic::Ordering::Relaxed))) {
                Ok(v) => v.into_raw(),
                Err(_) => std::ptr::null_mut(),
            }
        }
    }
}


/// Convert raw HEVC/AAC/telemetry straight into the final MediaStore fd.
#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_muxRawFd(
    mut env: JNIEnv, _class: JClass,
    hevc: JString, aac: JString, telemetry: JString, fd: jint,
) -> jstring {
    let h: String = match env.get_string(&hevc) { Ok(v) => v.into(), Err(_) => return std::ptr::null_mut() };
    let a: String = match env.get_string(&aac) { Ok(v) => v.into(), Err(_) => return std::ptr::null_mut() };
    let t: String = match env.get_string(&telemetry) { Ok(v) => v.into(), Err(_) => return std::ptr::null_mut() };
    let messages = match load_messages(Path::new(&t)) {
        Ok(m) => m,
        Err(e) => { log::error!("{e}"); return std::ptr::null_mut(); }
    };
    let (payloads, pts, dur) = match build_packets(&messages) {
        Ok(x) => x,
        Err(e) => { log::error!("{e}"); return std::ptr::null_mut(); }
    };
    match mux_raw_files(Path::new(&h), Path::new(&a), Path::new(""),
                        Some(fd as std::os::fd::RawFd), &payloads, &pts, &dur) {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => match env.new_string(format!("mux: {e} (stage={})",
                MUX_STAGE.load(std::sync::atomic::Ordering::Relaxed))) {
            Ok(v) => v.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
    }
}

#[cfg(test)]
mod host_tests {
    use super::*;


    #[test]
    fn streaming_survives_abort() {
        let messages = load_messages(Path::new("/tmp/opencode/test.jsonl")).unwrap();
        let (payloads, pts, dur) = build_packets(&messages).unwrap();
        let out = Path::new("/tmp/opencode/abort_empty.mp4");
        let _ = std::fs::remove_file(out);
        let mut mux = StreamingMux::new(out, Path::new("/tmp/opencode/extracted.hevc"), Path::new("/tmp/opencode/test.aac")).unwrap();
        let hevc = std::fs::read("/tmp/opencode/extracted.hevc").unwrap();
        let frame = &hevc[..100_000.min(hevc.len())];
        for i in 0..20usize {
            mux.video_dur(frame, pts[i], dur[i], i == 0).unwrap();
            mux.gyrf(&payloads[i], pts[i]).unwrap();
        }
        mux.flush_io();
        // Simulate a crash: drop without finish()/write_trailer().
        drop(mux);
        println!("wrote /tmp/opencode/abort_empty.mp4 without trailer");
    }

    #[test]
    fn mux_raw_with_xreal_streams() {
        let messages = load_messages(Path::new("/tmp/opencode/test.jsonl")).unwrap();
        assert!(!messages.is_empty(), "no telemetry messages");
        let (payloads, pts, dur) = build_packets(&messages).unwrap();
        mux_raw_files(
            Path::new("/tmp/opencode/extracted.hevc"),
            Path::new("/tmp/opencode/test.aac"),
            Path::new("/tmp/opencode/host_mux_test.mp4"), None,
            &payloads, &pts, &dur,
        ).unwrap();
        println!("wrote /tmp/opencode/host_mux_test.mp4");
    }
}


/// Splits Annex-B bytes into individual NAL units (start code retained).
struct NalSplitter {
    buf: Vec<u8>,
    scanned: usize,
}

impl NalSplitter {
    fn new() -> Self { Self { buf: Vec::new(), scanned: 0 } }
    fn push(&mut self, data: &[u8]) { self.buf.extend_from_slice(data); }
    fn next_nal(&mut self) -> Option<(Vec<u8>, u8)> {
        let starts = |b: &[u8], from: usize| -> Option<(usize, usize)> {
            let mut i = from;
            while i + 3 < b.len() {
                if b[i] == 0 && b[i+1] == 0 && b[i+2] == 1 { return Some((i, 3)); }
                if i + 4 <= b.len() && b[i] == 0 && b[i+1] == 0 && b[i+2] == 0 && b[i+3] == 1 {
                    return Some((i, 4));
                }
                i += 1;
            }
            None
        };
        if self.buf.len() < self.scanned + 4 { return None; }

        // Annex-B starts with a start code. Otherwise treat as AVCC lengths.
        let has_start_code = (self.buf.len() >= self.scanned + 3
                && self.buf[self.scanned] == 0 && self.buf[self.scanned + 1] == 0
                && self.buf[self.scanned + 2] == 1)
                || (self.buf.len() >= self.scanned + 4
                && self.buf[self.scanned] == 0 && self.buf[self.scanned + 1] == 0
                && self.buf[self.scanned + 2] == 0 && self.buf[self.scanned + 3] == 1);
        if has_start_code {
        if let Some((at, slen)) = starts(&self.buf, self.scanned) {
            if let Some((next_at, _)) = starts(&self.buf, at + slen) {
                let nal = self.buf[at..next_at].to_vec();
                self.scanned = next_at;
                let typ = (self.buf[at + slen] & 0x7E) >> 1;
                if self.scanned == self.buf.len() { self.buf.clear(); self.scanned = 0; }
                return Some((nal, typ));
            }
            return None;
        }
        }

        // AVCC (length-prefixed): convert to Annex-B for the MOV muxer.
        let n = u32::from_be_bytes([
            self.buf[self.scanned], self.buf[self.scanned + 1],
            self.buf[self.scanned + 2], self.buf[self.scanned + 3],
        ]) as usize;
        if n == 0 || self.scanned + 4 + n > self.buf.len() { return None; }
        let body = &self.buf[self.scanned + 4..self.scanned + 4 + n];
        let mut nal = vec![0u8, 0, 0, 1];
        nal.extend_from_slice(body);
        let typ = (body[0] & 0x7E) >> 1;
        self.scanned += 4 + n;
        if self.scanned == self.buf.len() { self.buf.clear(); self.scanned = 0; }
        return Some((nal, typ));
        // Keep trailing bytes for the next call; compact once fully consumed.
        if self.scanned == self.buf.len() {
            self.buf.clear();
            self.scanned = 0;
        }
        Some((nal, typ))
    }
}

/// Writes a fragmented MP4 incrementally so an interrupted recording leaves
/// playable moof/mdat fragments on disk.
pub struct StreamingMux {
    octx: format::context::Output,
    video_idx: usize,
    audio_idx: usize,
    gyrf_idx: usize,
    video_tb: Rational,
    audio_tb: Rational,
    gyrf_tb: Rational,
    src_tb: Rational,
    splitter: NalSplitter,
    fragmented: bool,
    last_dts: [i64; 3],
    audio_bsf: Option<*mut ffi::AVBSFContext>,
    frame_dur_us: i64,
}

impl StreamingMux {
    fn new(path: &Path, hevc: &Path, aac: &Path) -> Result<Self, ffmpeg_next::Error> {
        ffmpeg_next::init()?;
        // Use demuxer-derived codec parameters, same as the verified CLI path.
        let mut hopts = Dictionary::new();
        hopts.set("format", "hevc");
        let hctx = format::input_with_dictionary(hevc, hopts)?;
        let mut aopts = Dictionary::new();
        aopts.set("format", "aac");
        let actx = format::input_with_dictionary(aac, aopts)?;
        let mut octx = format::output(path)?;

        let copy_stream = |octx: &mut format::context::Output,
                           par: *const ffi::AVCodecParameters,
                           tb: ffi::AVRational| -> Result<usize, ffmpeg_next::Error> {
            unsafe {
                let op = octx.as_mut_ptr();
                let ns = ffi::avformat_new_stream(op, std::ptr::null());
                if ns.is_null() { return Err(ffmpeg_next::Error::Unknown); }
                let r = ffi::avcodec_parameters_copy((*ns).codecpar, par);
                if r < 0 { return Err(ffmpeg_next::Error::from(r)); }
                (*(*ns).codecpar).codec_tag = 0;
                (*ns).time_base = tb;
                (*ns).id = (*op).nb_streams as i32 - 1;
                Ok((*ns).index as usize)
            }
        };
        let us = ffi::AVRational { num: 1, den: 1_000_000 };
        let hstream = hctx.streams().next().ok_or(ffmpeg_next::Error::Unknown)?;
        let htb = hstream.time_base();
        let hpar = unsafe { (*hstream.as_ptr()).codecpar as *const ffi::AVCodecParameters };
        let video_idx = copy_stream(&mut octx, hpar, htb.into())?;
        let astream = actx.streams().next().ok_or(ffmpeg_next::Error::Unknown)?;
        let atb = astream.time_base();
        let apar = unsafe { (*astream.as_ptr()).codecpar as *const ffi::AVCodecParameters };
        let audio_idx = copy_stream(&mut octx, apar, atb.into())?;

        let gyrf_idx = unsafe {
            let op = octx.as_mut_ptr();
            let ns = ffi::avformat_new_stream(op, std::ptr::null());
            if ns.is_null() { return Err(ffmpeg_next::Error::Unknown); }
            let par = (*ns).codecpar;
            (*par).codec_type = ffi::AVMediaType::AVMEDIA_TYPE_DATA;
            (*par).codec_id = ffi::AVCodecID::AV_CODEC_ID_BIN_DATA;
            (*ns).time_base = us;
            (*ns).id = (*op).nb_streams as i32 - 1;
            let key = std::ffi::CString::new("handler_name").unwrap();
            let val = std::ffi::CString::new("XREAL IMU").unwrap();
            ffi::av_dict_set(&mut (*ns).metadata, key.as_ptr(), val.as_ptr(), 0);
            (*ns).index as usize
        };
        unsafe {
            let of = (*octx.as_mut_ptr()).flags;
            (*octx.as_mut_ptr()).flags = of | 0x2000; // AVFMT_FLAG_FLUSH_PACKETS
        }
        let mut opts = Dictionary::new();
        opts.set("movflags", "+empty_moov");
        octx.write_header_with(opts)?;
        unsafe {
            let of = (*octx.as_mut_ptr()).flags;
            (*octx.as_mut_ptr()).flags = of | 0x2000; // AVFMT_FLAG_FLUSH_PACKETS
        }
        let out_tb: HashMap<usize, Rational> = octx.streams()
            .map(|st| (st.index(), st.time_base())).collect();
        Ok(Self {
            video_idx, audio_idx, gyrf_idx,
            video_tb: out_tb[&video_idx],
            audio_tb: out_tb[&audio_idx],
            gyrf_tb: out_tb[&gyrf_idx],
            src_tb: Rational::new(1, 1_000_000),
            splitter: NalSplitter::new(),
            fragmented: false,
            last_dts: [-1; 3],
            audio_bsf: None,
            frame_dur_us: 33_000,
            octx,
        })
    }

    fn write(&mut self, idx: usize, tb: Rational, data: &[u8], pts_us: i64,
             key: bool) -> Result<(), ffmpeg_next::Error> {
        let mut pkt = Packet::copy(data);
        pkt.set_stream(idx);
        pkt.set_pts(Some(pts_us));
        let slot = idx.min(2);
        let dts = pts_us.max(self.last_dts[slot] + 1);
        self.last_dts[slot] = dts;
        pkt.set_dts(Some(dts));
        pkt.set_duration(0);
        pkt.set_position(-1);
        if key { pkt.set_flags(ffmpeg_next::packet::Flags::KEY); }
        pkt.rescale_ts(self.src_tb, tb);
        if self.fragmented {
            pkt.write_interleaved(&mut self.octx)
        } else {
            unsafe {
                let r = ffi::av_write_frame(self.octx.as_mut_ptr(), ffmpeg_next::packet::Mut::as_mut_ptr(&mut pkt));
                if r < 0 { Err(ffmpeg_next::Error::from(r)) } else { Ok(()) }
            }
        }
    }

    fn video(&mut self, data: &[u8], pts_us: i64, key: bool) -> Result<(), ffmpeg_next::Error> {
        self.write(self.video_idx, self.video_tb, data, pts_us, key)
    }
    fn video_dur(&mut self, data: &[u8], pts_us: i64, dur_us: i64,
                 key: bool) -> Result<(), ffmpeg_next::Error> {
        let mut pkt = Packet::copy(data);
        pkt.set_stream(self.video_idx);
        pkt.set_pts(Some(pts_us));
        let dts = pts_us.max(self.last_dts[0] + 1);
        self.last_dts[0] = dts;
        pkt.set_dts(Some(dts));
        pkt.set_duration(dur_us);
        pkt.set_position(-1);
        if key { pkt.set_flags(ffmpeg_next::packet::Flags::KEY); }
        pkt.rescale_ts(self.src_tb, self.video_tb);
        if self.fragmented {
            pkt.write_interleaved(&mut self.octx)
        } else {
            unsafe {
                let r = ffi::av_write_frame(self.octx.as_mut_ptr(), ffmpeg_next::packet::Mut::as_mut_ptr(&mut pkt));
                if r < 0 { Err(ffmpeg_next::Error::from(r)) } else { Ok(()) }
            }
        }
    }
    fn audio(&mut self, data: &[u8], pts_us: i64) -> Result<(), ffmpeg_next::Error> {
        self.write(self.audio_idx, self.audio_tb, data, pts_us, false)
    }
    fn gyrf(&mut self, data: &[u8], pts_us: i64) -> Result<(), ffmpeg_next::Error> {
        self.write(self.gyrf_idx, self.gyrf_tb, data, pts_us, true)
    }
    fn flush_io(&mut self) {
        unsafe {
            // NULL packet flushes the interleaver queue.
            ffi::av_interleaved_write_frame(self.octx.as_mut_ptr(), std::ptr::null_mut());
            let pb = (*self.octx.as_mut_ptr()).pb;
            if !pb.is_null() { ffi::avio_flush(pb); }
        }
    }
    fn split(&mut self, data: &[u8]) -> Vec<(Vec<u8>, u8)> {
        self.splitter.push(data);
        let mut out = Vec::new();
        while let Some(nal) = self.splitter.next_nal() { out.push(nal); }
        out
    }

    fn finish(mut self) -> Result<(), ffmpeg_next::Error> {
        if let Some(mut ctx) = self.audio_bsf { unsafe { ffi::av_bsf_free(&mut ctx); } }
        self.octx.write_trailer()
    }
}

/// Open the muxer directly on the SAF fd: one continuous write, no copy.
#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_openMuxFd(
    mut env: JNIEnv, _class: JClass, fd: jint,
    hevc: JString, aac: JString,
) -> jlong {
    let h: String = match env.get_string(&hevc) { Ok(v) => v.into(), Err(_) => return 0 };
    let a: String = match env.get_string(&aac) { Ok(v) => v.into(), Err(_) => return 0 };
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let io = match StreamIo::from_write_seek(file) { Ok(v) => v, Err(_) => return 0 };
    let mut octx = match format::output_to_stream(io, Some("recording.mp4"), Some("mp4")) {
        Ok(o) => o, Err(_) => return 0,
    };
    let mut hopts = Dictionary::new();
    hopts.set("format", "hevc");
    let hctx = match format::input_with_dictionary(Path::new(&h), hopts) { Ok(c) => c, Err(_) => return 0 };
    let mut aopts = Dictionary::new();
    aopts.set("format", "aac");
    let actx = match format::input_with_dictionary(Path::new(&a), aopts) { Ok(c) => c, Err(_) => return 0 };
    let us = ffi::AVRational { num: 1, den: 1_000_000 };
    let copy = |octx: &mut format::context::Output,
                par: *const ffi::AVCodecParameters,
                tb: ffi::AVRational| -> Result<usize, ffmpeg_next::Error> {
        unsafe {
            let op = octx.as_mut_ptr();
            let ns = ffi::avformat_new_stream(op, std::ptr::null());
            if ns.is_null() { return Err(ffmpeg_next::Error::Unknown); }
            let r = ffi::avcodec_parameters_copy((*ns).codecpar, par);
            if r < 0 { return Err(ffmpeg_next::Error::from(r)); }
            (*(*ns).codecpar).codec_tag = 0;
            (*ns).time_base = tb;
            (*ns).id = (*op).nb_streams as i32 - 1;
            Ok((*ns).index as usize)
        }
    };
    let hs = hctx.streams().next().unwrap();
    let ht = hs.time_base();
    let hp = unsafe { (*hs.as_ptr()).codecpar as *const ffi::AVCodecParameters };
    let vi = copy(&mut octx, hp, ht.into()).unwrap_or(0);
    let as_ = actx.streams().next().unwrap();
    let at = as_.time_base();
    let ap = unsafe { (*as_.as_ptr()).codecpar as *const ffi::AVCodecParameters };
    let ai = copy(&mut octx, ap, at.into()).unwrap_or(1);
    let gi = unsafe {
        let op = octx.as_mut_ptr();
        let ns = ffi::avformat_new_stream(op, std::ptr::null());
        if ns.is_null() { return 0; }
        let par = (*ns).codecpar;
        (*par).codec_type = ffi::AVMediaType::AVMEDIA_TYPE_DATA;
        (*par).codec_id = ffi::AVCodecID::AV_CODEC_ID_BIN_DATA;
        (*ns).time_base = us;
        (*ns).id = (*op).nb_streams as i32 - 1;
        let key = std::ffi::CString::new("handler_name").unwrap();
        let val = std::ffi::CString::new("XREAL IMU").unwrap();
        ffi::av_dict_set(&mut (*ns).metadata, key.as_ptr(), val.as_ptr(), 0);
        (*ns).index as usize
    };
    let mut opts = Dictionary::new();
    opts.set("movflags", "+frag_keyframe+empty_moov");
    if octx.write_header_with(opts).is_err() { return 0; }
    let tb: HashMap<usize, Rational> = octx.streams()
        .map(|st| (st.index(), st.time_base())).collect();
    let mux = StreamingMux {
        video_idx: vi, audio_idx: ai, gyrf_idx: gi,
        video_tb: tb[&vi], audio_tb: tb[&ai], gyrf_tb: tb[&gi],
        src_tb: Rational::new(1, 1_000_000), splitter: NalSplitter::new(),
        fragmented: true, last_dts: [-1; 3], audio_bsf: None, frame_dur_us: 33_000, octx,
    };
    Box::into_raw(Box::new(mux)) as jlong
}

static mut LAST_MUX: Option<StreamingMux> = None;

/// Build a muxer on a duplicated fd of the final MediaStore file. This is the
/// one-write path: video/audio/gyrf are appended to the user-visible file and
/// the trailer is written at stop. No Android/data staging, no remux at stop.
fn build_mux_fd(fd: std::os::fd::RawFd, width: i32, height: i32,
                csd: &[u8], audio_csd: &[u8], fragmented: bool,
                frame_dur_us: i64) -> Result<StreamingMux, ffmpeg_next::Error> {
    ffmpeg_next::init()?;
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    let io = StreamIo::from_write_seek(file)?;
    let mut octx = format::output_to_stream(io, Some("recording.mp4"), Some("mp4"))?;
    let us = ffi::AVRational { num: 1, den: 1_000_000 };

    let add = |octx: &mut format::context::Output,
               codec_id: ffi::AVCodecID,
               codec_type: ffi::AVMediaType,
               tb: ffi::AVRational| -> Result<usize, ffmpeg_next::Error> {
        unsafe {
            let op = octx.as_mut_ptr();
            let ns = ffi::avformat_new_stream(op, std::ptr::null());
            if ns.is_null() { return Err(ffmpeg_next::Error::Unknown); }
            let par = (*ns).codecpar;
            (*par).codec_type = codec_type;
            (*par).codec_id = codec_id;
            (*par).codec_tag = 0;
            if codec_type == ffi::AVMediaType::AVMEDIA_TYPE_AUDIO {
                (*par).sample_rate = 48000;
                (*par).ch_layout.order = ffi::AVChannelOrder::AV_CHANNEL_ORDER_NATIVE;
                (*par).ch_layout.nb_channels = 1;
                (*par).ch_layout.u.mask = 1;
            }
            if codec_type == ffi::AVMediaType::AVMEDIA_TYPE_VIDEO {
                (*par).width = width;
                (*par).height = height;
            }
            (*ns).time_base = tb;
            (*ns).id = (*op).nb_streams as i32 - 1;
            Ok((*ns).index as usize)
        }
    };

    let vi = add(&mut octx, ffi::AVCodecID::AV_CODEC_ID_HEVC,
                 ffi::AVMediaType::AVMEDIA_TYPE_VIDEO, us)?;
    unsafe {
        let par = (*octx.streams().nth(vi).unwrap().as_ptr()).codecpar;
        (*par).codec_tag = u32::from_le_bytes(*b"hvc1");
        if !csd.is_empty() {
            (*par).extradata = ffi::av_malloc(csd.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
                as *mut u8;
            if (*par).extradata.is_null() { return Err(ffmpeg_next::Error::Unknown); }
            std::ptr::copy_nonoverlapping(csd.as_ptr(), (*par).extradata, csd.len());
            std::ptr::write_bytes((*par).extradata.add(csd.len()), 0,
                                  ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize);
            (*par).extradata_size = csd.len() as i32;
        }
    }
    let ai = add(&mut octx, ffi::AVCodecID::AV_CODEC_ID_AAC,
                 ffi::AVMediaType::AVMEDIA_TYPE_AUDIO, us)?;
    unsafe {
        let par = (*octx.streams().nth(ai).unwrap().as_ptr()).codecpar;
        (*par).profile = ffi::AV_PROFILE_AAC_LOW;
        if !audio_csd.is_empty() {
            (*par).extradata = ffi::av_malloc(audio_csd.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
                as *mut u8;
            if (*par).extradata.is_null() { return Err(ffmpeg_next::Error::Unknown); }
            std::ptr::copy_nonoverlapping(audio_csd.as_ptr(), (*par).extradata, audio_csd.len());
            std::ptr::write_bytes((*par).extradata.add(audio_csd.len()), 0,
                                  ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize);
            (*par).extradata_size = audio_csd.len() as i32;
        }
    }
    let gi = unsafe {
        let op = octx.as_mut_ptr();
        let ns = ffi::avformat_new_stream(op, std::ptr::null());
        if ns.is_null() { return Err(ffmpeg_next::Error::Unknown); }
        let par = (*ns).codecpar;
        (*par).codec_type = ffi::AVMediaType::AVMEDIA_TYPE_DATA;
        (*par).codec_id = ffi::AVCodecID::AV_CODEC_ID_BIN_DATA;
        (*ns).time_base = us;
        (*ns).id = (*op).nb_streams as i32 - 1;
        let key = std::ffi::CString::new("handler_name").unwrap();
        let val = std::ffi::CString::new("XREAL IMU").unwrap();
        ffi::av_dict_set(&mut (*ns).metadata, key.as_ptr(), val.as_ptr(), 0);
        (*ns).index as usize
    };
    // empty_moov breaks Gallery/Photos; faststart needs a second pass. Both are
    // forbidden by spec, so fragmented writes use frag_keyframe only and the
    // non-fragmented moov stays at the tail (standard ISO BMFF layout).
    if fragmented {
        let mut opts = Dictionary::new();
        opts.set("movflags", "+frag_keyframe");
        octx.write_header_with(opts)?;
    } else {
        octx.write_header()?;
    }
    let tb: HashMap<usize, Rational> = octx.streams()
        .map(|st| (st.index(), st.time_base())).collect();
    Ok(StreamingMux {
        video_idx: vi, audio_idx: ai, gyrf_idx: gi,
        video_tb: tb[&vi], audio_tb: tb[&ai], gyrf_tb: tb[&gi],
        src_tb: Rational::new(1, 1_000_000),
        splitter: NalSplitter::new(), fragmented,
        last_dts: [-1; 3], audio_bsf: None, frame_dur_us, octx,
    })
}

/// Build codec parameters directly from Java-supplied format: no demuxer seed.
fn build_mux(output: &Path, width: i32, height: i32,
             csd: &[u8], fragmented: bool) -> Result<StreamingMux, ffmpeg_next::Error> {
    ffmpeg_next::init()?;
    let mut octx = format::output(output)?;
    let us = ffi::AVRational { num: 1, den: 1_000_000 };

    let add = |octx: &mut format::context::Output,
               codec_id: ffi::AVCodecID,
               codec_type: ffi::AVMediaType,
               tb: ffi::AVRational| -> Result<usize, ffmpeg_next::Error> {
        unsafe {
            let op = octx.as_mut_ptr();
            let ns = ffi::avformat_new_stream(op, std::ptr::null());
            if ns.is_null() { return Err(ffmpeg_next::Error::Unknown); }
            let par = (*ns).codecpar;
            (*par).codec_type = codec_type;
            (*par).codec_id = codec_id;
            (*par).codec_tag = 0;
            if codec_type == ffi::AVMediaType::AVMEDIA_TYPE_AUDIO {
                (*par).sample_rate = 48000;
                (*par).ch_layout.order = ffi::AVChannelOrder::AV_CHANNEL_ORDER_NATIVE;
                (*par).ch_layout.nb_channels = 1;
                (*par).ch_layout.u.mask = 1;
            }
            if codec_type == ffi::AVMediaType::AVMEDIA_TYPE_VIDEO {
                (*par).width = width;
                (*par).height = height;
            }
            (*ns).time_base = tb;
            (*ns).id = (*op).nb_streams as i32 - 1;
            Ok((*ns).index as usize)
        }
    };

    let vi = add(&mut octx, ffi::AVCodecID::AV_CODEC_ID_HEVC,
                 ffi::AVMediaType::AVMEDIA_TYPE_VIDEO, us)?;
    unsafe {
        let par = (*octx.streams().nth(vi).unwrap().as_ptr()).codecpar;
        // hvc1 keeps VPS/SPS/PPS in the sample entry; Android players require it
        // where hev1 (in-band parameter sets) is not decoded.
        (*par).codec_tag = u32::from_le_bytes(*b"hvc1");
        if !csd.is_empty() {
            (*par).extradata = ffi::av_malloc(csd.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
                as *mut u8;
            if (*par).extradata.is_null() { return Err(ffmpeg_next::Error::Unknown); }
            std::ptr::copy_nonoverlapping(csd.as_ptr(), (*par).extradata, csd.len());
            std::ptr::write_bytes((*par).extradata.add(csd.len()), 0,
                                  ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize);
            (*par).extradata_size = csd.len() as i32;
        }
    }
    let ai = add(&mut octx, ffi::AVCodecID::AV_CODEC_ID_AAC,
                 ffi::AVMediaType::AVMEDIA_TYPE_AUDIO, us)?;
    let gi = unsafe {
        let op = octx.as_mut_ptr();
        let ns = ffi::avformat_new_stream(op, std::ptr::null());
        if ns.is_null() { return Err(ffmpeg_next::Error::Unknown); }
        let par = (*ns).codecpar;
        (*par).codec_type = ffi::AVMediaType::AVMEDIA_TYPE_DATA;
        (*par).codec_id = ffi::AVCodecID::AV_CODEC_ID_BIN_DATA;
        (*ns).time_base = us;
        (*ns).id = (*op).nb_streams as i32 - 1;
        let key = std::ffi::CString::new("handler_name").unwrap();
        let val = std::ffi::CString::new("XREAL IMU").unwrap();
        ffi::av_dict_set(&mut (*ns).metadata, key.as_ptr(), val.as_ptr(), 0);
        (*ns).index as usize
    };
    if fragmented {
        let mut opts = Dictionary::new();
        opts.set("movflags", "+frag_keyframe+empty_moov");
        octx.write_header_with(opts)?;
    } else {
        let mut opts = Dictionary::new();
        opts.set("movflags", "+faststart");
        octx.write_header_with(opts)?;
    }
    let tb: HashMap<usize, Rational> = octx.streams()
        .map(|st| (st.index(), st.time_base())).collect();
    Ok(StreamingMux {
        video_idx: vi, audio_idx: ai, gyrf_idx: gi,
        video_tb: tb[&vi], audio_tb: tb[&ai], gyrf_tb: tb[&gi],
        src_tb: Rational::new(1, 1_000_000),
        splitter: NalSplitter::new(), fragmented, last_dts: [-1; 3], audio_bsf: None, frame_dur_us: 33_000, octx,
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_openMuxError(
    mut env: JNIEnv, _class: JClass,
    output: JString, width: jint, height: jint, csd: jbyteArray,
) -> jstring {
    let o: String = match env.get_string(&output) { Ok(v) => v.into(), Err(_) => return std::ptr::null_mut() };
    let c = unsafe { JByteArray::from_raw(csd) };
    let c = match env.convert_byte_array(c) { Ok(v) => v, Err(_) => return std::ptr::null_mut() };
    match build_mux(Path::new(&o), width as i32, height as i32, &c, true) {
        Ok(m) => { unsafe { LAST_MUX = Some(m); } std::ptr::null_mut() }
        Err(e) => match env.new_string(format!("{e}")) {
            Ok(v) => v.into_raw(), Err(_) => std::ptr::null_mut(),
        },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_openDirectMuxError(
    mut env: JNIEnv, _class: JClass,
    output: JString, width: jint, height: jint, csd: jbyteArray,
) -> jstring {
    let o: String = match env.get_string(&output) { Ok(v) => v.into(), Err(_) => return std::ptr::null_mut() };
    let c = unsafe { JByteArray::from_raw(csd) };
    let c = match env.convert_byte_array(c) { Ok(v) => v, Err(_) => return std::ptr::null_mut() };
    match build_mux(Path::new(&o), width as i32, height as i32, &c, false) {
        Ok(m) => { unsafe { LAST_MUX = Some(m); } std::ptr::null_mut() }
        Err(e) => match env.new_string(format!("{e}")) {
            Ok(v) => v.into_raw(), Err(_) => std::ptr::null_mut(),
        },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_openStreamMuxFdError(
    mut env: JNIEnv, _class: JClass,
    fd: jint, width: jint, height: jint,
    video_csd: jbyteArray, audio_csd: jbyteArray,
    fragmented: jboolean, frame_dur_us: jlong,
) -> jstring {
    let v = unsafe { JByteArray::from_raw(video_csd) };
    let v = match env.convert_byte_array(v) {
        Ok(x) => x,
        Err(_) => return std::ptr::null_mut(),
    };
    let a = unsafe { JByteArray::from_raw(audio_csd) };
    let a = match env.convert_byte_array(a) {
        Ok(x) => x,
        Err(_) => return std::ptr::null_mut(),
    };
    match build_mux_fd(fd as std::os::fd::RawFd, width as i32, height as i32,
                       &v, &a, fragmented != 0, frame_dur_us as i64) {
        Ok(m) => { unsafe { LAST_MUX = Some(m); } std::ptr::null_mut() }
        Err(e) => match env.new_string(format!("{e}")) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        },
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_setAudioCsd(
    mut env: JNIEnv, _class: JClass, handle: jlong, csd: jbyteArray,
) -> jboolean {
    if handle == 0 { return 0; }
    let c = unsafe { JByteArray::from_raw(csd) };
    let c = match env.convert_byte_array(c) { Ok(v) => v, Err(_) => return 0 };
    if c.is_empty() { return 0; }
    let mux = unsafe { &mut *(handle as *mut StreamingMux) };
    unsafe {
        let par = (*mux.octx.streams().nth(mux.audio_idx).unwrap().as_ptr()).codecpar;
        if !(*par).extradata.is_null() { ffi::av_freep(&mut (*par).extradata as *mut _ as *mut _); }
        (*par).extradata = ffi::av_malloc(c.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
        if (*par).extradata.is_null() { return 0; }
        std::ptr::copy_nonoverlapping(c.as_ptr(), (*par).extradata, c.len());
        std::ptr::write_bytes((*par).extradata.add(c.len()), 0,
                              ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize);
        (*par).extradata_size = c.len() as i32;
        (*par).profile = ffi::AV_PROFILE_AAC_LOW;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_lastHandle(
    _env: JNIEnv, _class: JClass,
) -> jlong {
    unsafe {
        match LAST_MUX.take() {
            Some(m) => Box::into_raw(Box::new(m)) as jlong,
            None => 0,
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_setCsd(
    mut env: JNIEnv, _class: JClass, handle: jlong, csd: jbyteArray,
) -> jboolean {
    if handle == 0 { return 0; }
    let c = unsafe { JByteArray::from_raw(csd) };
    let c = match env.convert_byte_array(c) { Ok(v) => v, Err(_) => return 0 };
    if c.is_empty() { return 0; }
    let mux = unsafe { &mut *(handle as *mut StreamingMux) };
    unsafe {
        let par = (*mux.octx.streams().nth(mux.video_idx).unwrap().as_ptr()).codecpar;
        if !(*par).extradata.is_null() { ffi::av_freep(&mut (*par).extradata as *mut _ as *mut _); }
        (*par).extradata = ffi::av_malloc(c.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize) as *mut u8;
        if (*par).extradata.is_null() { return 0; }
        std::ptr::copy_nonoverlapping(c.as_ptr(), (*par).extradata, c.len());
        std::ptr::write_bytes((*par).extradata.add(c.len()), 0,
                              ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize);
        (*par).extradata_size = c.len() as i32;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_writeVideo(
    mut env: JNIEnv, _class: JClass, handle: jlong,
    video: jbyteArray, pts_us: jlong, key: jboolean,
) -> jstring {
    if handle == 0 { return std::ptr::null_mut(); }
    let mux = unsafe { &mut *(handle as *mut StreamingMux) };
    let v = unsafe { JByteArray::from_raw(video) };
    let v = match env.convert_byte_array(v) { Ok(v) => v, Err(_) => return std::ptr::null_mut() };
    let nals = mux.split(&v);
    for (nal, typ) in nals {
        let is_key = key != 0 || typ == 19 || typ == 20;
        let dur_us = mux.frame_dur_us;
        if let Err(e) = mux.video_dur(&nal, pts_us, dur_us, is_key) {
            return match env.new_string(format!("writeVideo: {e}")) {
                Ok(v) => v.into_raw(), Err(_) => std::ptr::null_mut(),
            };
        }
    }
    std::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_writeAudio(
    mut env: JNIEnv, _class: JClass, handle: jlong,
    audio: jbyteArray, pts_us: jlong,
) -> jboolean {
    if handle == 0 { return 0; }
    let mux = unsafe { &mut *(handle as *mut StreamingMux) };
    let a = unsafe { JByteArray::from_raw(audio) };
    let a = match env.convert_byte_array(a) { Ok(v) => v, Err(_) => return 0 };
    if !a.is_empty() && mux.audio(&a, pts_us).is_err() { return 0; }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_writeGyrf(
    mut env: JNIEnv, _class: JClass, handle: jlong,
    gyrf: jbyteArray, pts_us: jlong,
) -> jboolean {
    if handle == 0 { return 0; }
    let mux = unsafe { &mut *(handle as *mut StreamingMux) };
    let g = unsafe { JByteArray::from_raw(gyrf) };
    let g = match env.convert_byte_array(g) { Ok(v) => v, Err(_) => return 0 };
    if !g.is_empty() && mux.gyrf(&g, pts_us).is_err() { return 0; }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn Java_com_syameimarukoa_xreal_1recorder_GyroflowInjector_closeMux(
    _env: JNIEnv, _class: JClass, handle: jlong,
) -> jboolean {
    if handle == 0 { return 0; }
    let mux = unsafe { Box::from_raw(handle as *mut StreamingMux) };
    match mux.finish() { Ok(()) => 1, Err(e) => { log::error!("closeMux failed: {e}"); 0 } }
}
