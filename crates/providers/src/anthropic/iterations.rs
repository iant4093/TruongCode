//! A receipt can contain several sampling attempts. Accumulate the four
//! independent counters as we decode, without retaining arbitrary metadata.

use serde::de::{
    value::MapAccessDeserializer, DeserializeSeed, Error, MapAccess, SeqAccess, Visitor,
};
use serde::{Deserialize, Deserializer};
use std::fmt;

pub(super) const MAX_ITERATIONS: usize = 4096;

#[derive(Debug, Default, Deserialize)]
pub(super) struct Totals {
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub cache_read_input_tokens: Option<u32>,
    pub cache_creation_input_tokens: Option<u32>,
}

fn add(total: &mut Option<u32>, value: Option<u32>) {
    if let Some(n) = value {
        *total = Some(total.unwrap_or(0).saturating_add(n));
    }
}

// Require an object for each iteration. A positional array must not be
// interpreted as the four fields of a struct.
struct Entry;

impl<'de> DeserializeSeed<'de> for Entry {
    type Value = Totals;

    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<Self::Value, D::Error> {
        de.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Entry {
    type Value = Totals;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an Anthropic usage iteration")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Totals, A::Error> {
        Totals::deserialize(MapAccessDeserializer::new(map))
    }
}

pub(super) fn sum<'de, D: Deserializer<'de>>(de: D) -> Result<Totals, D::Error> {
    struct Iterations;

    impl<'de> Visitor<'de> for Iterations {
        type Value = Totals;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an array of Anthropic usage iterations")
        }

        fn visit_unit<E: Error>(self) -> Result<Totals, E> {
            Ok(Totals::default())
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Totals, A::Error> {
            let mut total = Totals::default();
            for _ in 0..MAX_ITERATIONS {
                let Some(item) = seq.next_element_seed(Entry)? else {
                    return Ok(total);
                };
                add(&mut total.input_tokens, item.input_tokens);
                add(&mut total.output_tokens, item.output_tokens);
                add(
                    &mut total.cache_read_input_tokens,
                    item.cache_read_input_tokens,
                );
                add(
                    &mut total.cache_creation_input_tokens,
                    item.cache_creation_input_tokens,
                );
            }
            if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                return Err(A::Error::custom("too many Anthropic usage iterations"));
            }
            Ok(total)
        }
    }

    de.deserialize_any(Iterations)
}
