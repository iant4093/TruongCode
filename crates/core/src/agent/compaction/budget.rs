//! Free input space requested for a new step. The provider's hard input and
//! output limits are independent of the automatic summary trigger.
use super::CompactionBudget;

/// Explicit context space reserved before automatic compaction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CompactionBuffer {
    /// A fixed number of tokens. Zero waits until the context is full.
    Tokens(u32),
    /// Percentage of the model's window, from 1 up to (but excluding) 100.
    Percent(f64),
}

impl CompactionBuffer {
    /// Strict decimal percentage syntax used by both config and interactive
    /// settings. Zero is allowed only as an explicit token reserve.
    pub fn percentage(value: &str) -> Option<Self> {
        let number = value.strip_suffix('%')?;
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let whole = match number.split_once('.') {
            Some((whole, fraction)) if digits(fraction) => whole,
            Some(_) => return None,
            None => number,
        };
        if !digits(whole) || whole.len() > 2 || whole.starts_with('0') {
            return None;
        }
        number
            .parse::<f64>()
            .ok()
            .filter(|n| (1.0..100.0).contains(n))
            .map(Self::Percent)
    }

    /// Compute the threshold for this model. A reserve that would leave no
    /// usable input falls back to 15%, with a 16k minimum on 32k+ windows.
    pub fn budget(self, window: u32) -> Option<CompactionBudget> {
        if window == 0 {
            return None;
        }
        let requested = match self {
            Self::Tokens(tokens) => tokens,
            Self::Percent(share) if (1.0..100.0).contains(&share) => {
                (f64::from(window) * share / 100.0).round() as u32
            }
            Self::Percent(_) => window,
        };
        let reserve = if requested < window {
            requested
        } else {
            let fraction = (u64::from(window) * 15 / 100) as u32;
            if window >= 32_000 {
                fraction.max(16_000)
            } else {
                fraction
            }
        };
        Some(CompactionBudget {
            window,
            trigger_tokens: window - reserve,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::CompactionBuffer::{Percent, Tokens};

    #[test]
    fn percentages_round_once_and_fractional_buffers_never_exhaust_the_window() {
        assert_eq!(Tokens(0).budget(0), None);
        for (setting, window, expected) in [
            (Percent(12.5), 100, 87),
            (Percent(20.0), 200_000, 160_000),
            (Tokens(0), 1, 1),
            (Tokens(10_000), 100_000, 90_000),
            (Tokens(32_000), 32_000, 16_000),
            (Tokens(u32::MAX), 200_000, 170_000),
            (Tokens(50_000), 10_000, 8_500),
            (Percent(99.99), 2, 2),
            (Percent(f64::NAN), 32_000, 16_000),
            (Percent(100.0), u32::MAX, 3_650_722_201),
        ] {
            let b = setting.budget(window).unwrap();
            assert_eq!((b.window, b.trigger_tokens), (window, expected));
            assert!(b.reached(u64::from(expected)));
            assert!(!b.reached(u64::from(expected - 1)));
        }
    }
}
