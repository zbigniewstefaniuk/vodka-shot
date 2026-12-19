use super::layout::{Block, FULL_WIDTH, PAD};
use super::*;
use crate::{Pool, Rgb};

fn check_size(view: &PerfView, scale: f32) {
    let size = view.size();
    let picture = view.draw(&Theme::EMBER, scale);
    assert_eq!(picture.width, (size.width * scale).round() as u32);
    assert_eq!(picture.height, (size.height * scale).round() as u32);
    assert_eq!(picture.pixels.len(), (picture.width * picture.height) as usize);
}

fn mb(value: u64) -> u64 {
    value << 20
}

fn pools() -> Vec<Pool> {
    [("Streamed textures", 1900, 0xf97316), ("Texture objects", 900, 0xfbbf24), ("Title memory copies", 640, 0x4ade80),
     ("Named by no pool", 380, 0x6b625b), ("4 smaller pools", 245, 0xa89f96)]
        .map(|(name, size, colour)| Pool { name: name.into(), bytes: mb(size), colour: Rgb::hex(colour) })
        .to_vec()
}

fn everything() -> PerfView {
    PerfView {
        version: "0.8.0".into(),
        fps: Some(18.4),
        frame_ms: Some(54.3),
        frames_ms: vec![54.0; 216],
        render: Some(([960, 540], [1920, 1080])),
        lows: Some(Lows { one_percent_ms: 96.0, tenth_percent_ms: 130.0, longest_ms: 140.0 }),
        limiter: Some(Limiter {
            headline: "CPU is the limit".into(), figure: Some("GPU 61% busy".into()),
            tip: Some("Turn on frame generation. Lower graphics won't help".into()), urgent: false,
        }),
        full: Some(Box::new(Full {
            queue_busy: Some(61.0),
            copied_mb: Some(1.53),
            cpu: Some(Cpu {
                own: 78.4,
                pc: 91.2,
                cores: vec![98.0, 96.0, 94.0, 90.0, 88.0, 71.0],
                threads: ["MainThread", "RenderThread", "thread 9120"].into_iter().zip([97.3, 88.1, 61.4])
                    .map(|(name, percent)| Thread { name: name.into(), percent }).collect(),
            }),
            ram: 9 << 30,
            ram_total: 32 << 30,
            vram: Some(Vram { used: mb(5300), target: Some(mb(5066)), budget: mb(5226), pools: pools() }),
            shared: Some((mb(700), 16 << 30)),
            textures: Some(Textures {
                pressure: 2,
                most_pressure: 4,
                thinned_far_to_near: [2, 1, 1, 0],
                detail_drop: 0,
                pool: Some(StreamPool { used: mb(1712), budget: mb(1800), refused_per_second: Some(1234.0) }),
            }),
            frame_warp: Some(FrameWarp::Note { text: "Off with frame generation".into(), problem: false }),
            pipelines: Pipelines { ready: 41_234, making: 2, queued: 40 },
        })),
        ..PerfView::default()
    }
}

#[test]
fn optional_blocks_take_space_only_when_present() {
    let mut v = PerfView {
        version: "0.7.8-beta.4".into(),
        fps: Some(61.0),
        frame_ms: Some(16.5),
        render: Some(([1280, 720], [1920, 1080])),
        lows: Some(Lows { one_percent_ms: 19.6, tenth_percent_ms: 26.3, longest_ms: 41.7 }),
        ..PerfView::default()
    };
    assert_eq!(v.size(), Size::new(280.0, 119.0));
    check_size(&v, 1.23);
    v.frame_generation = Some(FrameGeneration { backend: "DLSS".into(), ratio: 2.0, fps: 124.0 });
    assert_eq!(v.size(), Size::new(280.0, 119.0));
    v.limiter = Some(Limiter {
        headline: "VRAM nearly full".into(), figure: None, tip: Some("Lower texture quality".into()), urgent: true,
    });
    assert!(v.size().height > 119.0);
    check_size(&v, 0.82);
    v.full = Some(Box::default());
    let sparse = Layout::new(&v);
    assert_eq!(sparse.size.width, FULL_WIDTH);
    assert!(!sparse.blocks.iter().any(|(_, b)| matches!(b, Block::Graph(_) | Block::MemoryBar(_) | Block::Cores(_))));
    assert!(sparse.blocks.iter().any(|(_, b)| matches!(b, Block::Lows(_))));
    let before = sparse.size.height;
    let full = v.full.as_mut().unwrap();
    full.cpu = Some(Cpu { own: 46.0, pc: 92.0, cores: vec![50.0; 6], threads: Vec::new() });
    full.vram = Some(Vram { target: Some(7 << 30), budget: 8 << 30, ..Vram::default() });
    let layout = Layout::new(&v);
    assert!(layout.size.height >= before);
    let warned = layout.blocks.iter().filter(|(_, b)| matches!(b, Block::Meter { figure, .. } if figure.warn)).count();
    assert_eq!(warned, 1);
    assert!(layout.blocks.iter().any(|(_, b)| matches!(b, Block::Line { label: "Windows budget", .. })));
    for n in [0, 1, 5, 120] {
        v.frames_ms = vec![5.0; n];
        check_size(&v, 1.17);
    }
}

#[test]
fn full_panel_keeps_its_two_columns_apart_and_inside_the_panel() {
    let view = everything();
    let layout = Layout::new(&view);
    let column = (FULL_WIDTH - 2.0 * PAD - 24.0) / 2.0;
    let divide = PAD + column;
    for (rect, block) in &layout.blocks {
        assert!(rect.x >= 0.0 && rect.right() <= FULL_WIDTH && rect.bottom() <= layout.size.height);
        match block {
            Block::Header(_) | Block::Limiter { .. } => {}
            Block::Graph(_) => assert_eq!((rect.x, rect.right()), (0.0, divide + PAD)),
            _ => assert!(rect.right() <= divide || rect.x >= divide + 24.0, "{rect:?}"),
        }
    }
    let (strip, Block::Limiter { .. }) = layout.blocks.last().unwrap() else { panic!() };
    assert_eq!((strip.x, strip.width, strip.bottom()), (0.0, FULL_WIDTH, layout.size.height));
    assert!(layout.size.height < 760.0, "{}", layout.size.height);
    check_size(&view, 0.96);
    check_size(&view, 2.25);
}

#[test]
fn card_memory_rows_share_the_unit_of_the_card() {
    let mut view = everything();
    let units = |view: &PerfView| -> Vec<&'static str> {
        Layout::new(view).blocks.into_iter().filter_map(|(_, b)| match b {
            Block::Pool { figure, .. } => Some(figure.unit),
            _ => None,
        }).collect()
    };
    assert_eq!(units(&view), ["MB"; 5]);
    let vram = view.full.as_mut().unwrap().vram.as_mut().unwrap();
    vram.used = 12 << 30;
    assert_eq!(units(&view), ["GB"; 5]);
    let headings: Vec<_> = Layout::new(&view).blocks.into_iter().filter_map(|(_, b)| match b {
        Block::Section { title: "CARD MEMORY", figure, note, .. } => Some((figure.unwrap().value, note)),
        _ => None,
    }).collect();
    assert_eq!(headings, [("12.00".to_owned(), " of 4.95 GB target".to_owned())]);
}

#[test]
fn textures_show_pressure_bands_and_pool_use() {
    let view = everything();
    let layout = Layout::new(&view);
    let lines: Vec<_> = layout.blocks.iter().filter_map(|(_, b)| match b {
        Block::Line { label, figure } | Block::Meter { label, figure, .. } => Some((*label, figure.value.as_str(), figure.warn)),
        _ => None,
    }).collect();
    for expected in [
        ("Streaming pressure", "2 of 4", true),
        ("Texture detail (F10)", "Full", false),
        ("Title's pool", "95.1", true),
        ("Held / budget", "1,712 / 1,800", false),
        ("Loads refused", "1,234", true),
        ("Whole PC", "91.2", true),
        ("MainThread", "97.3", true),
        ("Copied per frame", "1.53", false),
        ("Pipelines ready", "41,234", false),
        ("In progress", "2 + 40 queued", false),
        ("Installed", "32.00", false),
    ] {
        assert!(lines.contains(&expected), "{expected:?} not in {lines:?}");
    }
    assert!(layout.blocks.iter().any(|(_, b)| matches!(b, Block::Bands([2, 1, 1, 0]))));
}

#[test]
fn compact_graph_ends_at_the_corners_and_joins_the_warning() {
    let mut v = PerfView {
        fps: Some(62.0), frame_ms: Some(16.1), render: Some(([1280, 720], [1920, 1080])),
        ..Default::default()
    };
    for n in [1, 120] {
        v.frames_ms = vec![16.1; n];
        for ratio in [1.0, 2.0, 3.0, 4.0] {
            v.frame_generation = (ratio > 1.0).then(|| FrameGeneration {
                backend: "DLSS".into(), ratio, fps: 62.0 * ratio,
            });
            let layout = Layout::new(&v);
            assert_eq!(layout.size, Size::new(280.0, 180.0));
            let (r, Block::Graph(_)) = layout.blocks.last().unwrap() else { panic!() };
            assert_eq!((r.x, r.y, r.width, r.height), (0.0, 117.0, 280.0, 63.0));
            let picture = v.draw(&Theme::EMBER, 1.0);
            assert!(!picture.span(picture.height - 1).contains(&0));
        }
    }
    v.limiter = Some(Limiter {
        headline: "VRAM nearly full".into(), figure: None, tip: None, urgent: true,
    });
    let layout = Layout::new(&v);
    let [.., (strip, Block::Limiter { .. }), (graph, Block::Graph(_))] = layout.blocks.as_slice() else { panic!() };
    assert_eq!(strip.bottom(), graph.y);
    assert_eq!(graph.bottom(), layout.size.height);
    let without_graph = strip.bottom() + 12.0;
    v.frames_ms.clear();
    assert_eq!(v.size().height, without_graph);
}

#[test]
fn generation_without_render_size_keeps_the_badge_and_real_rate() {
    let mut v = PerfView {
        fps: Some(312.0), frame_ms: Some(3.2), frames_ms: vec![3.2; 120],
        frame_generation: Some(FrameGeneration { backend: String::new(), ratio: 4.0, fps: 1248.0 }),
        ..Default::default()
    };
    let layout = Layout::new(&v);
    assert!(matches!(layout.blocks.as_slice(), [
        (_, Block::Header(_)), (_, Block::Rate { displayed: 1248.0, side: layout::Side::Real(312.0) }),
        (_, Block::Resolution(None, Some(_))), (_, Block::Graph(_)),
    ]));
    check_size(&v, 11.0 / 13.5);
    v.frame_generation = None;
    assert!(matches!(Layout::new(&v).blocks.as_slice(), [
        (_, Block::Header(_)), (_, Block::Rate { displayed: 312.0, side: layout::Side::FrameMs(3.2) }),
        (_, Block::Graph(_)),
    ]));
    v.full = Some(Box::default());
    let full = Layout::new(&v);
    assert!(matches!(&full.blocks[2], (r, Block::Graph(_)) if r.height == 105.0 && r.y == 89.0));
}

#[test]
fn extremes_and_long_text_render() {
    let long = "A very long name × ".repeat(20);
    let v = PerfView {
        version: long.clone(),
        fps: Some(f32::MAX),
        frame_ms: Some(f32::INFINITY),
        frame_generation: Some(FrameGeneration { backend: long.clone(), ratio: 4.0, fps: 9999.0 }),
        render: Some(([u32::MAX; 2], [u32::MAX; 2])),
        lows: Some(Lows { one_percent_ms: 0.0, tenth_percent_ms: f32::NAN, longest_ms: f32::MAX }),
        limiter: Some(Limiter { headline: long.clone(), figure: None, tip: Some(long.clone()), urgent: true }),
        frames_ms: vec![5.0, 5.0, f32::MAX, 500.0, f32::NAN, -1.0, f32::INFINITY],
        full: Some(Box::new(Full {
            queue_busy: Some(f32::NAN),
            copied_mb: Some(f32::INFINITY),
            cpu: Some(Cpu {
                own: f32::NAN,
                pc: f32::INFINITY,
                cores: [f32::NAN, -5.0, 400.0, 50.0].repeat(32),
                threads: vec![Thread { name: long.clone(), percent: f32::MAX }; 3],
            }),
            ram: u64::MAX,
            vram: Some(Vram {
                used: u64::MAX, target: Some(1), budget: 0,
                pools: vec![Pool { name: long.clone(), bytes: u64::MAX, colour: Rgb::hex(0xff0000) }; 3],
            }),
            shared: Some((u64::MAX, 0)),
            textures: Some(Textures {
                pressure: u32::MAX,
                most_pressure: u32::MAX,
                thinned_far_to_near: [u32::MAX; 4],
                detail_drop: u32::MAX,
                pool: Some(StreamPool { used: u64::MAX, budget: 0, refused_per_second: Some(f32::MAX) }),
            }),
            frame_warp: Some(FrameWarp::Note { text: long, problem: true }),
            pipelines: Pipelines { ready: u64::MAX, making: u64::MAX, queued: u64::MAX },
            ..Full::default()
        })),
    };
    check_size(&v, 1.0);
}
