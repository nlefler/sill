//! The wire of sound, microphone, camera, touch, the Connection Test and the Sill Folder, against the bytes and keys
//! Sources/StreamProtocol gives (Tests/checks/protocol, compatibility, microphone, native-touch, connection-test).

use sill_proto::*;

#[test]
fn base64_is_swifts() {
    for (raw, text) in [(&b""[..], ""), (b"f", "Zg=="), (b"fo", "Zm8="), (b"foo", "Zm9v"), (&[0xF8, 0xF0, 0x21, 0x2C, 0], "+PAhLAA=")] {
        assert_eq!(base64_encode(raw), text);
        assert_eq!(base64_decode(text).as_deref(), Some(raw));
    }
    for bad in ["Zg", "Zg=", "not base64!", "Zg==Zg==", "===="] {
        assert_eq!(base64_decode(bad), None, "{bad}");
    }
}

#[test]
fn audio_formats_and_packets() {
    let json = br#"{"codec":"aac-eld","sampleRate":48000,"channels":2,"framesPerPacket":480,"primingFrames":240,"bitrate":128000,"epoch":3,"cookie":"+OZQAA==","source":"app","app":"Safari","later":1}"#;
    let Some(AudioMessage::Format(f)) = AudioMessage::decode(&[&[1u8][..], json].concat()) else { panic!() };
    assert!(f.playable());
    assert_eq!(f.cookie_bytes().unwrap(), [0xF8, 0xE6, 0x50, 0]);
    assert!(!AudioFormat { codec: "opus".into(), ..f.clone() }.playable());
    let p = AudioPackets { epoch: 0x0102, seq: 7, segment_start: true, packets: vec![vec![9, 8], vec![7]] };
    let d = p.encode().unwrap();
    assert_eq!(d, [2, 1, 2, 0, 0, 0, 7, 1, 2, 0, 2, 9, 8, 0, 1, 7]);
    assert_eq!(AudioMessage::decode(&d), Some(AudioMessage::Packets(p)));
    assert_eq!(AudioMessage::decode(&d[..d.len() - 1]), None, "cut short");
    assert_eq!(AudioMessage::decode(&[&d[..], &[0]].concat()), None, "bytes left over");
    assert_eq!(AudioMessage::decode(&[2, 0, 0, 0, 0, 0, 0, 0, 0]), None, "no packets");
    assert_eq!(AudioMessage::decode(&[9, 1]), None, "a later type");
    assert_eq!(AudioMessage::decode(&[]), None);
}

#[test]
fn microphone_messages() {
    let offer = MicrophoneMessage::Format(MicrophoneFormat::offer(true, None)).message(0.0).unwrap();
    assert_eq!((offer.kind, &offer.payload[..]), (Kind::Microphone, &b"\x01{\"claim\":true}"[..]));
    assert_eq!(MicrophoneMessage::End.message(0.0).unwrap().payload, [3]);
    let f = MicrophoneFormat::epoch(9, 240, &[0xF8, 0xE6, 0x30, 0]);
    let m = MicrophoneMessage::Format(f.clone()).message(0.0).unwrap();
    assert_eq!(MicrophoneMessage::decode(&m.payload), Some(MicrophoneMessage::Format(f)));
    let s: MicrophoneState = decode_json(br#"{"state":"inUse","codecs":["aac-eld"]}"#).unwrap();
    assert!(s.wanted() && s.takes_offers() && s.takes_eld());
    let later: MicrophoneState = decode_json(br#"{"state":"somethingNew","codecs":["opus"]}"#).unwrap();
    assert!(!later.wanted() && !later.takes_offers() && !later.takes_eld());
}

#[test]
fn camera_messages() {
    let pic = CameraMessage::Picture { epoch: 1, seq: 2, data: vec![0, 0, 0, 1, 5] };
    let m = pic.message(12.5, true).unwrap();
    assert_eq!((m.kind, m.timestamp, m.is_keyframe), (Kind::Camera, 12.5, true));
    assert_eq!(m.payload, [2, 0, 1, 0, 0, 0, 2, 0, 0, 0, 1, 5]);
    assert_eq!(CameraMessage::decode(&m.payload), Some(pic));
    assert!(CameraMessage::Picture { epoch: 1, seq: 2, data: vec![0; CameraMessage::MAX_PICTURE + 1] }.message(0.0, false).is_none());
    let Some(CameraMessage::Demand(d)) = CameraMessage::decode(b"\x03{\"width\":1280,\"height\":720,\"fps\":30,\"maxBitrate\":4000000,\"token\":4}") else { panic!() };
    assert_eq!((d.width, d.max_bitrate, d.keyframe), (Some(1280), Some(4_000_000), None));
    assert_eq!(encode_json(&CameraFormat::stopped()), br#"{"stop":true}"#);
}

#[test]
fn touches() {
    assert_eq!(encode_json(&TouchFrame::on(true)), br#"{"on":true}"#);
    assert_eq!(encode_json(&TouchFrame::touches(vec![])), br#"{"touches":[]}"#);
    assert_eq!(encode_json(&TouchFrame::touches(vec![Finger::new(1, 0.512_341, 0.4)])), br#"{"touches":[{"id":1,"x":0.51234,"y":0.4}]}"#);
}

#[test]
fn connection_test_messages() {
    let ask = TestMessage::Ask(TestAsk { test: Some(5), step: Some("down".into()), away: Some(false), report: None });
    let m = ask.message().unwrap();
    assert_eq!(m.payload, b"\x01{\"test\":5,\"step\":\"down\",\"away\":false}");
    assert_eq!(TestMessage::decode(&m.payload), Some(ask));
    let said = br#"{"test":5,"to":"start","mac":{"link":"ethernet","speed":1000,"model":"Ann's Mac","system":"27.3","band":"9","signal":4,"router":{"middle":-1,"most":1,"worst":1,"jitter":0,"sent":20,"lost":0}},"seconds":99}"#;
    let Some(TestMessage::Answer(a)) = TestMessage::decode(&[&[2u8][..], said].concat()) else { panic!() };
    let mac = a.mac.unwrap();
    assert_eq!((mac.link.as_deref(), mac.speed, mac.system.as_deref()), (Some("ethernet"), Some(1000), Some("27.3")));
    assert_eq!((mac.model, mac.band, mac.signal, mac.router), (None, None, None, None), "held to its form");
    assert_eq!(a.seconds, Some(8.0));
    assert_eq!(TestMessage::decode(&[3; 100]), Some(TestMessage::Padding(114)));
    assert_eq!(TestMessage::decode(&vec![1; 20_000]), None);
    let t = Trips::of(&[4.0, 2.0, 9.0, 3.0], 5).unwrap();
    assert_eq!((t.middle, t.most, t.worst, t.sent, t.lost), (3.5, 9.0, 9.0, 5, 1));
    assert!(clean_version("0.8.0 (4)") && clean_version("27.1") && !clean_version("10.0.0.1") && !clean_version("home"));
}

#[test]
fn settings_and_lists_of_a_newer_mac() {
    let s: HdrState = decode_json(br#"{"running":"pq","without":"","keepsUpAt":48,"choices":["off","pq"]}"#).unwrap();
    assert_eq!((s.running.as_deref(), s.without.as_deref(), s.keeps_up_at), (Some("pq"), Some(""), Some(48)));
    let c = HostSettingsChange { token: Some(1), hdr: Some("pq".into()), ..Default::default() };
    assert_eq!(encode_json(&c), br#"{"token":1,"hdr":"pq"}"#);
}

#[test]
fn sill_folder_messages() {
    let e = SyncEntry { name: "a/b.txt".into(), size: 3, sha256: "x".into(), ..Default::default() };
    let t = FileTransfer::sync_list("tok".into(), vec![e], 1, vec![], 9);
    let text = String::from_utf8(t.payload().unwrap()).unwrap();
    assert_eq!(text, r#"{"op":"syncList","folder":"tok","entries":[{"name":"a/b.txt","size":3,"sha256":"x"}],"skipped":1,"depth":9}"#);
    let plan = FileTransfer::read(br#"{"op":"syncPlan","steps":[{"op":"rename","name":"a","to":"b","sha256":"h","folder":true}],"skipped":0}"#).unwrap();
    assert_eq!(plan.steps.unwrap()[0].to.as_deref(), Some("b"));
}
