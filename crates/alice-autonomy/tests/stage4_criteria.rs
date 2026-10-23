//! Критерии этапа 4 (Computer Vision): ROI change detection и grounding-
//! бенчмарк. Детерминированные проверки, не требующие живого экрана.
//!
//! Живые замеры (ground-truth с реального стола, DPI ≠100%) требуют среды и
//! выполняются пробами: `cargo run -p alice-platform --example dpi_probe`
//! и `cargo run -p alice-autonomy --example grounding_probe -- --file truth.csv`.

#![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

use alice_autonomy::{run_uia_benchmark, verdict_uia, GroundTruthUia, Roi, Verdict};

fn truth(name: &'static str, query: &'static str, enabled: bool, expected: bool) -> GroundTruthUia {
    GroundTruthUia {
        element_name: name,
        query,
        enabled,
        expected_reliable: expected,
    }
}

#[test]
fn roi_crop_and_change_detection_are_deterministic() {
    // 16×16 кадр BGRA.
    let before = vec![0u8; 16 * 16 * 4];
    let mut after = before.clone();
    let idx = (8 * 16 + 8) * 4;
    after[idx + 2] = 255; // пометить пиксель в центре региона
    let roi = Roi {
        x: 4,
        y: 4,
        width: 8,
        height: 8,
    };

    let (cropped, w, h) = roi.crop(&before, 16, 16).expect("crop");
    assert_eq!((w, h), (8, 8));
    assert_eq!(cropped.len(), 8 * 8 * 4);

    assert_eq!(roi.changed(&before, &after, 16, 16), Some(true));
    assert_eq!(roi.changed(&before, &before, 16, 16), Some(false));

    // Частично вне кадра — обрезается; полностью вне — None.
    let (_, w, h) = Roi {
        x: 14,
        y: 14,
        width: 8,
        height: 8,
    }
    .crop(&before, 16, 16)
    .expect("clamp");
    assert_eq!((w, h), (2, 2));
    assert_eq!(
        Roi {
            x: 40,
            y: 0,
            width: 4,
            height: 4
        }
        .changed(&before, &after, 16, 16),
        None
    );
}

#[test]
fn grounding_benchmark_measures_accuracy_and_erroneous_actions() {
    let set = vec![
        truth("OK", "ok", true, true),
        truth("Cancel", "ok", true, false),
        truth("Отмена", "ок", true, false),
        truth("OkButton", "ok", false, false), // 50 < порог → rejected
    ];
    let report = run_uia_benchmark(&set);
    assert_eq!(report.total, 4);
    assert_eq!(report.confirmed, 1);
    assert_eq!(report.rejected, 3);
    assert_eq!(report.false_positives, 0);
    assert_eq!(report.misses, 0);
    assert!((report.accuracy - 1.0).abs() < 1e-9);
    assert_eq!(report.erroneous_actions, 0.0);
}

#[test]
fn verdict_enum_is_stable() {
    assert_eq!(
        verdict_uia(&truth("OK", "ok", true, true)),
        Verdict::Confirmed
    );
    assert_eq!(
        verdict_uia(&truth("Cancel", "ok", true, false)),
        Verdict::Rejected
    );
    assert_eq!(
        verdict_uia(&truth("OkButton", "ok", true, false)),
        Verdict::FalsePositive
    );
    assert_eq!(
        verdict_uia(&truth("Resume", "start", true, true)),
        Verdict::Miss
    );
}
