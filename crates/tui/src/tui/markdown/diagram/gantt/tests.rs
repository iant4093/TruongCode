use super::*;

fn input(body: &str) -> Option<Schedule> {
    parse(&body.lines().collect::<Vec<_>>())
}

#[test]
fn calendar_and_numeric_dates_share_an_exact_millisecond_scale() {
    for (source, format, expected) in [
        ("1970-01-01", "YYYY-MM-DD", 0),
        ("2024-02-29T00:00", "YYYY-MM-DD HH:mm", 1_709_164_800_000),
        ("1969-12-31 23:59:59", "YYYY-MM-DD HH:mm:ss", -1000),
        ("-10.125", "X", -10125),
        ("0.5", "s", 500),
        ("1025", "x", 1025),
    ] {
        assert_eq!(dates::instant(source, format), Some(expected));
    }
    for (source, expected) in [
        ("1.5w", 907_200_000),
        ("1.5 d", 129_600_000),
        ("1h", 3_600_000),
        ("5.5m", 330_000),
        ("5.001s", 5_001),
        ("20ms", 20),
        ("0d", 0),
    ] {
        assert_eq!(dates::duration(source), Some(expected));
    }
    for invalid in [
        "1.2ms",
        "0.0009s",
        "-10m",
        "1.s",
        "1..2s",
        "1day",
        "999999999999999999w",
        "1e2s",
    ] {
        assert_eq!(dates::duration(invalid), None, "{invalid}");
    }
    assert_eq!(
        dates::stamp(-1, "%Y-%m-%d %H:%M:%S.%L %%").as_deref(),
        Some("1969-12-31 23:59:59.999 %")
    );
}

#[test]
fn all_prior_dependencies_determine_the_next_start_and_its_bar() {
    let chart=input("title Shipping\ndateFormat YYYY-MM-DD\naxisFormat %m/%d\nsection Release\nBatch one :done, hidden1, 2024-02-28, 24h\nBatch two :crit, active, hidden2, 2024-02-28, 2024-03-01\n公開 :milestone, after hidden2 hidden1, 0d").unwrap();
    assert_eq!(chart.text(),"Shipping\n02/28\n03/01\nRelease\nBatch one [done]\nBatch two [crit] [active]\n公開 [milestone]");
    let Entry::Task(last) = chart.entries.last().unwrap() else {
        panic!("expected final milestone")
    };
    assert_eq!(last.start, chart.range.1);
    assert_eq!(last.end, last.start);
    let rows = chart.render(90, &Theme::default());
    assert!(rows.last().unwrap().to_string().ends_with('◆'));
    assert!(rows
        .iter()
        .any(|r| r.to_string().contains("Batch two") && r.to_string().ends_with('━')));
    for width in 0..=240 {
        let lines = chart.render(width, &Theme::default());
        assert!(lines.iter().all(|row| row.width() <= width), "{width}");
        assert_eq!(chart.fits(width), width >= 8);
        if chart.fits(width) {
            assert!(lines.iter().any(|row| row.to_string().contains("公開")));
            assert!(lines.last().unwrap().to_string().ends_with('◆'));
        }
    }
}

#[test]
fn time_ranges_include_zero_length_and_limits_without_overflow() {
    let body = "dateFormat X\naxisFormat %H:%M:%S.%L\nEvent :milestone, -1.5, 0ms";
    let chart = input(body).unwrap();
    assert_eq!(chart.text(), "23:59:58.500\nEvent [milestone]");
    let view = chart.render(80, &Theme::default());
    assert_eq!(
        view.iter()
            .map(|line| line.to_string().matches('◆').count())
            .sum::<usize>(),
        1
    );
    let chart = input("First :0000-01-01, 9999-12-31").unwrap();
    assert_eq!(chart.column(chart.range.1, 240), 239);
    assert_eq!(chart.column(chart.range.0, 240), 0);
    assert!(chart
        .render(240, &Theme::default())
        .iter()
        .all(|row| row.width() <= 240));
}

#[test]
fn invalid_or_unsupported_schedule_data_keeps_the_original_fence() {
    for bad in [
        "title Only",
        "section Build",
        "dateFormat HH:mm\nX :12:00, 1h",
        "X :after missing, 1h",
        "X :2026-01-02, 2026-01-01",
        "X :2026-02-29, 1w",
        "X :2026-01-04 25:01, 1h",
        "X :a, 2026-01-01, 1d\nY :a, after a, 1w",
        "X :a, 2026-01-01, 1d\nY :after a b, 1w",
        "X :active, done, 2025-01-01, 1d",
        "X :done, done, 2025-01-01, 1d",
        "X :, 2024-01-01, 1h",
        "X :2025-01-01, 1h\nsection Empty",
        "axisFormat %q\nX :2025-01-01, 1d",
        "excludes weekends\nX :2024-01-01, 1w",
        "dateFormat x\nX :9223372036854775807, 1ms",
        "dateFormat x\nX :9223372036854775807, 0ms",
        "dateFormat x\nX :-9223372036854775807, 9223372036854775807",
        "X :9999-12-31, 1d",
        "X :2025-01-01, 1d\nY :incomplete",
    ] {
        assert!(input(bad).is_none(), "accepted {bad:?}");
    }
}
