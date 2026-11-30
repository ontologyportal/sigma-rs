//! Request bodies that arrive in the URL.
//!
//! Android's WebView hands an intercepted request to the app without its
//! body, so the UI (`packages/web/src/services/native.ts`) sends a call's
//! body there as percent-encoded pieces in the query of successive requests
//! to the same path: `?id=<call>&last=<0|1>&part=<piece>`. The pieces are
//! cut anywhere in the UTF-8 encoding, so they are joined as bytes.

use std::collections::HashMap;
use std::sync::Mutex;

/// Bodies whose pieces are still arriving, by call id.
#[derive(Default)]
pub struct UrlBodies(Mutex<HashMap<String, Vec<u8>>>);

/// What a request's query says about its body.
#[derive(Debug, PartialEq)]
pub enum Body {
    /// Not a piece: the body is the request's own.
    Own,
    /// A piece of a body still arriving.
    Partial,
    /// The last piece arrived: the whole body.
    Whole(Vec<u8>),
}

impl UrlBodies {
    /// Take in the piece `query` carries, if any.
    pub fn accept(&self, query: Option<&str>) -> Body {
        let Some(query) = query else {
            return Body::Own;
        };
        let (mut id, mut last, mut part) = (None, false, None);
        for pair in query.split('&') {
            match pair.split_once('=') {
                Some(("id", value)) => id = Some(value),
                Some(("last", value)) => last = value == "1",
                Some(("part", value)) => part = Some(value),
                _ => {}
            }
        }
        let (Some(id), Some(part)) = (id, part) else {
            return Body::Own;
        };
        let mut pending = self.0.lock().expect("pending bodies");
        let body = pending.entry(id.to_string()).or_default();
        body.extend(percent_encoding::percent_decode_str(part));
        if !last {
            return Body::Partial;
        }
        Body::Whole(pending.remove(id).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_without_pieces_keep_their_own_body() {
        let bodies = UrlBodies::default();
        assert_eq!(bodies.accept(None), Body::Own);
        assert_eq!(bodies.accept(Some("x=1")), Body::Own);
    }

    #[test]
    fn pieces_join_into_the_body_even_inside_a_character() {
        let bodies = UrlBodies::default();
        // U+00E9 is %C3%A9 in UTF-8: its two bytes arrive in different pieces.
        assert_eq!(
            bodies.accept(Some("id=a&last=0&part=%7B%22k%22%3A%22%C3")),
            Body::Partial
        );
        assert_eq!(
            bodies.accept(Some("id=b&last=1&part=%5B%5D")),
            Body::Whole(b"[]".to_vec())
        );
        assert_eq!(
            bodies.accept(Some("id=a&last=1&part=%A9%22%7D")),
            Body::Whole("{\"k\":\"\u{e9}\"}".as_bytes().to_vec())
        );
        assert_eq!(
            bodies.accept(Some("id=a&last=1&part=")),
            Body::Whole(Vec::new()),
            "a finished body is forgotten"
        );
    }
}
