//! Count the two lists in a standard verbose N3 pool reply without
//! materializing every transaction hash. Anything else uses read_reply.

use std::{fmt, marker::PhantomData};

use serde::{
    de::{value::MapAccessDeserializer, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply<'a> {
    jsonrpc: &'a str,
    id: &'a str,
    #[serde(deserialize_with = "object")]
    result: Counts,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Counts {
    #[serde(deserialize_with = "count_strings")]
    verified: usize,
    #[serde(deserialize_with = "count_strings")]
    unverified: usize,
    #[serde(default, rename = "height")]
    _height: u64,
}

pub(super) fn strict_counts(text: &str, status: u16) -> Option<(usize, usize)> {
    if status != 200 || !text.is_ascii() || text.as_bytes().contains(&b'\\') {
        return None;
    }
    let mut input = serde_json::Deserializer::from_str(text);
    let reply: Reply<'_> = object(&mut input).ok()?;
    input.end().ok()?;
    (reply.jsonrpc == "2.0" && reply.id == super::REQUEST_ID)
        .then_some((reply.result.verified, reply.result.unverified))
}

// Serde's derived struct reader also accepts positional arrays. Both the
// envelope and the result must be actual objects before using named counts.
fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(input: D) -> Result<T, D::Error> {
    struct Object<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a JSON object")
        }

        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }

    input.deserialize_map(Object(PhantomData))
}

fn count_strings<'de, D: Deserializer<'de>>(input: D) -> Result<usize, D::Error> {
    struct Count;

    impl<'de> Visitor<'de> for Count {
        type Value = usize;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list of strings")
        }

        fn visit_seq<S: SeqAccess<'de>>(self, mut entries: S) -> Result<usize, S::Error> {
            let mut count = 0;
            while entries.next_element::<&str>()?.is_some() {
                count += 1;
            }
            Ok(count)
        }
    }

    input.deserialize_seq(Count)
}
