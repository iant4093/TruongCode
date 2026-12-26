use super::*;
use crate::agent::{DocumentAttachment, RecordingAttachment};
use crate::message::ToolResultImage;

fn receipt(i: usize, bytes: usize) -> CallOutcome {
    let mut row = CallOutcome {
        call_id: i.to_string(),
        name: "read".into(),
        output: format!("Result {i}"),
        is_error: false,
        truncated: false,
        diff: Some(format!("+line {i}")),
        images: Vec::new(),
        documents: Vec::new(),
        recordings: Vec::new(),
        cancelled: false,
        exit_code: None,
    };
    let data = "a".repeat(bytes);
    if bytes > 0 {
        match i % 3 {
            0 => row
                .images
                .push(ToolResultImage::new("image/png", data, None)),
            1 => row.documents.push(DocumentAttachment {
                media_type: "application/pdf".into(),
                data,
                name: None,
            }),
            _ => row.recordings.push(RecordingAttachment {
                media_type: "audio/wav".into(),
                data,
                name: None,
            }),
        };
    }
    row
}

#[test]
fn media_admission_is_a_bounded_prefix_independent_of_completion_order() {
    let sizes = [3, 4, 2, 3, 1, 0, 1];
    for order in [
        [0, 1, 2, 3, 4, 5, 6],
        [6, 5, 4, 3, 2, 1, 0],
        [4, 2, 6, 5, 3, 0, 1],
        [3, 6, 2, 0, 1, 5, 4],
    ] {
        let mut batch = Batch {
            limit: 10,
            ..Batch::new()
        };
        for i in order {
            batch.record(i, receipt(i, sizes[i]));
            assert!(batch.bytes <= batch.limit);
            assert_eq!(
                batch.bytes,
                batch.rows.values().map(media_size).sum::<usize>()
            );
        }
        let rows = batch.into_order();
        assert_eq!(rows.len(), sizes.len());
        for (i, row) in rows.iter().enumerate() {
            let original = receipt(i, sizes[i]);
            if i < 3 || sizes[i] == 0 {
                assert_eq!(row, &original);
            } else {
                assert!(row.truncated && !row.is_error && !row.cancelled);
                assert_eq!(row.diff, original.diff);
                assert_eq!(media_size(row), 0);
                assert_eq!(row.call_id, i.to_string());
                assert!(row.output.starts_with(&original.output));
                assert_eq!(row.output.matches("media omitted").count(), 1);
            }
        }
    }
}

#[test]
fn rejecting_a_mixed_result_keeps_text_and_diff_inside_their_limits() {
    for output in [
        "end\n".repeat(MAX_TOOL_OUTPUT_LINES),
        "界".repeat(MAX_TOOL_OUTPUT_BYTES / 3),
    ] {
        let mut mixed = receipt(0, 1);
        mixed.documents = receipt(1, 1).documents;
        mixed.recordings = receipt(2, 1).recordings;
        mixed.output = output;
        let mut batch = Batch {
            limit: 2,
            ..Batch::new()
        };
        batch.record(0, mixed);
        let rows = batch.into_order();
        let result = &rows[0];
        assert!(result.truncated && result.output.contains("media omitted"));
        assert!(result.output.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(result.output.lines().count() <= MAX_TOOL_OUTPUT_LINES);
        assert!(
            result.images.is_empty() && result.recordings.is_empty() && result.documents.is_empty()
        );
        assert_eq!(result.diff.as_deref(), Some("+line 0"));
    }
}
