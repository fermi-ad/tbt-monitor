//! areaDetector images (NTNDArray) over loopback: read once and monitored,
//! the pixels as raw bytes (no network).
use epics_client::data::{rows_of, to_sets, PvData, Scalar, ScalarArray, ScalarType};
use epics_client::ndarray::{NdArrayMonitor, NdEvent};
use epics_client::pva::{PvaClient, PvaError};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

const T: Duration = Duration::from_secs(3);

fn sc(ty: ScalarType, v: Scalar) -> PvData {
    PvData::Scalar(ty, v)
}

fn dim(size: i64) -> PvData {
    PvData::Struct {
        id: "dimension_t".into(),
        fields: vec![
            ("size".into(), sc(ScalarType::I32, Scalar::Int(size))),
            ("offset".into(), sc(ScalarType::I32, Scalar::Int(0))),
            ("fullSize".into(), sc(ScalarType::I32, Scalar::Int(size))),
            ("binning".into(), sc(ScalarType::I32, Scalar::Int(1))),
            ("reverse".into(), sc(ScalarType::Bool, Scalar::Bool(false))),
        ],
    }
}

/// An NTNDArray as areaDetector serves it: a `value` union with the
/// selected member, the dimensions, the id, the time and the codec.
fn image(member: &str, ty: ScalarType, pixels: ScalarArray, w: i64, h: i64, id: i64) -> PvData {
    PvData::Struct {
        id: "epics:nt/NTNDArray:1.0".into(),
        fields: vec![
            (
                "value".into(),
                PvData::Union {
                    id: "".into(),
                    selected: Some((member.into(), Box::new(PvData::Array(ty, pixels)))),
                },
            ),
            (
                "codec".into(),
                PvData::Struct {
                    id: "codec_t".into(),
                    fields: vec![("name".into(), sc(ScalarType::Str, Scalar::Text("".into())))],
                },
            ),
            (
                "dimension".into(),
                PvData::StructArray {
                    id: "dimension_t".into(),
                    items: vec![dim(w), dim(h)],
                },
            ),
            ("uniqueId".into(), sc(ScalarType::I32, Scalar::Int(id))),
            (
                "dataTimeStamp".into(),
                PvData::Struct {
                    id: "time_t".into(),
                    fields: vec![
                        (
                            "secondsPastEpoch".into(),
                            sc(ScalarType::I64, Scalar::Int(7)),
                        ),
                        ("nanoseconds".into(), sc(ScalarType::I32, Scalar::Int(5))),
                        ("userTag".into(), sc(ScalarType::I32, Scalar::Int(0))),
                    ],
                },
            ),
        ],
    }
}

fn mono8(w: i64, h: i64, id: i64, base: u64) -> PvData {
    let px = (0..(w * h) as u64).map(|i| (i + base) % 256).collect();
    image(
        "ubyteValue",
        ScalarType::U8,
        ScalarArray::UInt(px),
        w,
        h,
        id,
    )
}

fn serve(name: &str, v: &PvData) -> (pvxs_sys::Server, SocketAddr) {
    let server = pvxs_sys::Server::start_isolated().expect("server");
    server.handle().open_rows(name, rows_of(v)).expect("open");
    let addr = format!("127.0.0.1:{}", server.tcp_port()).parse().unwrap();
    (server, addr)
}

#[test]
fn a_get_gives_the_pixels_as_bytes_with_their_shape() {
    let (_s, addr) = serve("T:Image", &mono8(4, 3, 42, 0));
    let mut c = PvaClient::connect_to(addr).expect("client");
    let a = c.get_ndarray("T:Image", T).expect("image");
    assert_eq!(a.data_type, 1, "UInt8");
    assert_eq!(a.dims, vec![4, 3]);
    assert_eq!(a.bytes, (0u8..12).collect::<Vec<_>>());
    assert_eq!(a.unique_id, 42);
    assert_eq!(a.timestamp_ns, 7_000_000_005);
    assert_eq!(a.codec, "");
}

#[test]
fn sixteen_bit_pixels_keep_both_bytes_in_host_order() {
    let px = ScalarArray::UInt(vec![1, 0x1234, 0xffff]);
    let v = image("ushortValue", ScalarType::U16, px, 3, 1, 1);
    let (_s, addr) = serve("T:Image16", &v);
    let mut c = PvaClient::connect_to(addr).expect("client");
    let a = c.get_ndarray("T:Image16", T).expect("image");
    assert_eq!(a.data_type, 3, "UInt16");
    let words: Vec<u16> = a
        .bytes
        .chunks(2)
        .map(|b| u16::from_ne_bytes([b[0], b[1]]))
        .collect();
    assert_eq!(words, vec![1, 0x1234, 0xffff]);
}

#[test]
fn a_pv_that_is_no_image_is_an_error_not_a_panic() {
    let scalar = PvData::Struct {
        id: "epics:nt/NTScalar:1.0".into(),
        fields: vec![("value".into(), sc(ScalarType::F64, Scalar::Float(1.5)))],
    };
    let (_s, addr) = serve("T:Scalar", &scalar);
    let mut c = PvaClient::connect_to(addr).expect("client");
    match c.get_ndarray("T:Scalar", T) {
        Err(PvaError::Get(m)) => assert!(m.contains("NTNDArray"), "{m}"),
        other => panic!("{other:?}"),
    }
}

/// The next image within 5 s.
fn next_image(m: &mut NdArrayMonitor) -> epics_client::ndarray::NdArray {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        match m.poll(Duration::from_millis(100)) {
            NdEvent::Image(a) => return a,
            NdEvent::Failed(e) => panic!("{e}"),
            _ => {}
        }
    }
    panic!("no image");
}

#[test]
fn a_monitor_gives_the_image_and_then_each_new_one() {
    let (s, addr) = serve("T:Live", &mono8(4, 2, 1, 0));
    let mut m = NdArrayMonitor::connect_to(addr, "T:Live").expect("monitor");
    assert_eq!(m.name(), "T:Live");
    let first = next_image(&mut m);
    assert_eq!((first.unique_id, first.bytes[0]), (1, 0));
    s.handle()
        .post_sets("T:Live", to_sets("", &mono8(4, 2, 2, 9)))
        .expect("post");
    let second = next_image(&mut m);
    assert_eq!(second.unique_id, 2);
    assert_eq!(second.bytes[0], 9);
    assert_eq!(second.dims, vec![4, 2]);
}

#[test]
fn a_quiet_monitor_says_idle_within_its_timeout() {
    let (_s, addr) = serve("T:Quiet", &mono8(2, 2, 1, 0));
    let mut m = NdArrayMonitor::connect_to(addr, "T:Quiet").expect("monitor");
    next_image(&mut m);
    let t = Instant::now();
    assert_eq!(m.poll(Duration::from_millis(50)), NdEvent::Idle);
    assert!(t.elapsed() < Duration::from_secs(1));
}
