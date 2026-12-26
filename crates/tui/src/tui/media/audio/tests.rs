use super::*;

fn samples() -> Arc<Soundtrack> {
    Arc::new(Soundtrack {
        rate: 16,
        frames: vec![[16384, 8192], [0, -16384], [-16384, 0], [4096, 8192]],
    })
}

#[test]
fn remote_markers_always_disable_local_output() {
    assert!(local(|_| false));
    for tag in [
        "SSH_CONNECTION",
        "SSH_CLIENT",
        "SSH_TTY",
        "SSH_ORIGINAL_COMMAND",
        "MOSH_IP",
        "MOSH_PORT",
        "MOSH_KEY",
        "MOSH_CONNECTION",
    ] {
        assert!(!local(|key| key == tag));
    }
}

#[test]
fn output_only_opens_on_actions_and_stops_on_pause_drop_and_device_failure() {
    let track = samples();
    let end = Some(Duration::from_millis(125));
    let mut audio = Audio::default();
    audio.update(&track, Duration::ZERO, end, true, |_, _| panic!());
    audio.enabled = true;
    audio.update(&track, Duration::ZERO, end, false, |_, _| panic!());
    audio.update(&track, Duration::ZERO, end, true, |input, _| {
        Arc::ptr_eq(&input, &track)
    });
    let bus = audio.output.as_ref().unwrap().0.clone();
    assert!(!audio.clone().enabled);
    assert!(!bus.stopped.load(Ordering::Acquire));
    audio.update(&track, Duration::ZERO, None, true, |_, _| panic!());
    assert!(bus.stopped.load(Ordering::Acquire));
    assert!(audio.enabled);
    audio.update(&track, Duration::ZERO, end, true, |_, _| true);
    let second = audio.output.as_ref().unwrap().0.clone();
    second.stopped.store(true, Ordering::Release);
    audio.update(&track, Duration::ZERO, end, false, |_, _| panic!());
    assert!(audio.failed && !audio.enabled && audio.output.is_none());
    audio.mute();
    audio.enabled = true;
    audio.update(&track, Duration::ZERO, end, true, |_, _| true);
    let third = audio.output.as_ref().unwrap().0.clone();
    drop(audio);
    assert!(third.stopped.load(Ordering::Acquire));
}

#[test]
fn gain_resampling_seek_and_frame_ceiling_use_the_video_clock() {
    let track = samples();
    let bus = Mixer::default();
    let mut head = 0;
    let mut audio = Audio::default();
    for _ in 0..30 {
        audio.adjust('↑');
    }
    assert_eq!(audio.volume, 100);
    bus.sync(
        16,
        Duration::ZERO,
        Duration::from_millis(125),
        audio.volume,
        true,
    );
    let mut stereo = Vec::new();
    bus.render(&track, &mut head, 32, 2, |_, l, r| stereo.push((l, r)), 8);
    assert_eq!(stereo[0], (0.5, 0.25));
    assert_eq!(stereo[1], (0.25, -0.125));
    assert_eq!(stereo[2], (0., -0.5));
    assert_eq!(&stereo[6..], &[(0., 0.); 2]);
    assert_eq!(head, 3 * 32);
    bus.sync(
        16,
        Duration::from_millis(125),
        Duration::from_millis(250),
        50,
        true,
    );
    bus.render(&track, &mut head, 16, 1, |_, l, _| assert_eq!(l, -0.125), 1);
    for _ in 0..30 {
        audio.adjust('↓');
    }
    assert_eq!(audio.volume, 0);
    bus.sync(
        16,
        Duration::ZERO,
        Duration::from_millis(250),
        audio.volume,
        true,
    );
    bus.render(
        &track,
        &mut head,
        16,
        2,
        |_, l, r| assert_eq!((l, r), (0., 0.)),
        4,
    );
    bus.sync(16, Duration::ZERO, Duration::from_millis(250), 90, true);
    bus.stopped.store(true, Ordering::Release);
    bus.render(
        &track,
        &mut head,
        16,
        2,
        |_, l, r| assert_eq!((l, r), (0., 0.)),
        4,
    );
}
