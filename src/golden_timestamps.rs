//! Assert the Rust timestamp formatter against the committed golden table,
//! generated from the reference Python implementation (see
//! `docs/notes/timestamp-golden.md`).

use super::timestamp::{format_timestamp, StampStyle};
use crate::time::Millis;

const GOLDEN: &str = include_str!("../fixtures/timestamp-golden.json");

#[test]
fn formatter_matches_python_golden_table() {
    let doc: serde_json::Value = serde_json::from_str(GOLDEN).expect("golden table must parse");
    let cases = doc["cases"].as_array().expect("cases array");

    // Every combo the table claims to cover must actually appear.
    let mut seen = std::collections::BTreeSet::new();
    for case in cases {
        seen.insert((
            case["style"].as_str().unwrap().to_string(),
            case["hmformat"].as_u64().unwrap(),
            case["format"].as_u64().unwrap(),
            case["precision"].as_u64().unwrap(),
        ));
    }
    for hmformat in 0..=6u64 {
        for format in 0..=3u64 {
            for precision in 0..=3u64 {
                for style in ["default", "custom"] {
                    assert!(
                        seen.contains(&(style.to_string(), hmformat, format, precision)),
                        "golden table is missing {style} style hmformat={hmformat} format={format} precision={precision}"
                    );
                }
            }
        }
    }

    let mut failures = Vec::new();
    for case in cases {
        let legacy_hmformat = case["hmformat"].as_u64().unwrap() as u8;
        let style = StampStyle {
            prefix: case["prefix"].as_str().unwrap().to_string(),
            suffix: case["suffix"].as_str().unwrap().to_string(),
            delimiter: case["delimiter"].as_str().unwrap().to_string(),
            weight: case["weight"].as_str().unwrap().to_string(),
            slant: case["slant"].as_str().unwrap().to_string(),
            underline: case["underline"].as_str().unwrap().to_string(),
            font: case["font"].as_str().unwrap().to_string(),
            fontsize: case["fontsize"].as_i64().unwrap(),
            textcolour: case["textcolour"].as_str().unwrap().to_string(),
            bgcolour: case["bgcolour"].as_str().unwrap().to_string(),
            format: case["format"].as_u64().unwrap() as u8,
            // `hmformat` 0 now means "no time"; legacy 0-6 are shifted to 1-7.
            hmformat: legacy_hmformat + 1,
            precision: case["precision"].as_u64().unwrap() as u8,
        };

        let position_ms = case["position_ms"].as_u64().unwrap() as f64;
        let out = format_timestamp(Millis::new(position_ms), &style);

        let expected_ts = case["timestamp"].as_str().unwrap();
        let expected_stamp = case["stamp_string"].as_str().unwrap();
        if out.timestamp != expected_ts || out.stamp_string != expected_stamp {
            failures.push(format!(
                "position_ms={} hmformat={} format={} precision={} style={}: expected {} (stamp_string {:?}), got {} (stamp_string {:?})",
                position_ms as u64,
                case["hmformat"],
                case["format"],
                case["precision"],
                case["style"].as_str().unwrap(),
                expected_ts,
                expected_stamp,
                out.timestamp,
                out.stamp_string
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "{} mismatches against the Python oracle:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
