//! Additional provider diagnostics for a rejected input. Only called after
//! excluding rate, payload and media limits in the enclosing classifier.

pub(super) fn input_exceeds_window(detail: &str) -> bool {
    // Some gateways include the code and type before the message. A bare
    // token-limit label is useful, but matching anywhere could turn an
    // "output token limit exceeded" into a paid history compaction.
    if matches!(
        detail.trim().trim_end_matches(['.', '!']),
        "too many tokens" | "token limit exceeded"
    ) || detail.contains("too many tokens: size limit exceeded by ")
    {
        return true;
    }

    if [
        "input is too long for the requested model",
        "input is too long for the selected model",
        "input is too long for requested model",
        "input is too long for selected model",
        "too large for the model's configured input limit",
        "too large for the models configured input limit",
        "number of input tokens exceeds maximum length",
        "exceeded this model context window limit",
        "range of input length should be [",
        "is longer than the model's context length",
        "is longer than the models context length",
        "exceeds maximum allowed input length of ",
        "inputs` tokens + `max new tokens` must be <=",
        "inputs tokens + max new tokens must be <=",
    ]
    .iter()
    .any(|marker| detail.contains(marker))
        || (detail.contains("exceeds the context window")
            && ["input", "prompt", "messages", "request"]
                .iter()
                .any(|s| detail.contains(s)))
        || (detail.contains("input token count") && detail.contains("exceeds the maximum"))
    {
        return true;
    }

    // TokenHub can emit the limit with a comma-separated token count,
    // including the requested output budget in the input arithmetic.
    if detail.contains("input tokens")
        && ["exceed the ", "exceeds the "].iter().any(|verb| {
            detail.split(verb).skip(1).any(|tail| {
                tail.starts_with("model context limit")
                    || tail.starts_with("model's context limit")
                    || tail.starts_with("models context limit")
            })
        })
    {
        return true;
    }
    detail.split("model context limit ").skip(1).any(|tail| {
        if tail.starts_with("exceeded") {
            return true;
        }
        let count = tail.trim_start_matches(|c: char| c.is_ascii_digit() || c == ',');
        count.len() < tail.len()
            && (count.starts_with(" tokens exceeded") || count.starts_with(" token exceeded"))
    })
}
