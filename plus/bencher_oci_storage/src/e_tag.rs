//! `ETag`s as S3 gives them: the MD5 of an object put whole or of one part.

use bytes::Bytes;
use md5::{Digest as _, Md5};

/// The hex MD5 of bytes held in chunks.
pub(crate) fn md5_hex<'a, I>(chunks: I) -> String
where
    I: IntoIterator<Item = &'a Bytes>,
{
    let mut md5 = Md5::new();
    for chunk in chunks {
        md5.update(chunk);
    }
    hex::encode(md5.finalize())
}

/// Whether an `ETag` without its quotes has the form of an MD5, as that of an object put whole on S3
/// does. The file store's never does.
pub(crate) fn is_md5(e_tag: &str) -> bool {
    e_tag.len() == 32 && e_tag.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// An `ETag` without its quotes, the form in which two `ETag`s compare.
pub(crate) fn unquoted(e_tag: &str) -> &str {
    e_tag.trim_matches('"')
}
