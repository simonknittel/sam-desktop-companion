//! The framing of the messages of gRPC in the body of an HTTP/2 stream: one
//! byte for the compression, the length in 4 bytes (big-endian), then the
//! message

use bytes::{Buf, BufMut, Bytes, BytesMut};

const PREFIX_LENGTH: usize = 5;

/// Far above the frames of the game (`maximum_frame_bytes` of the catalog of
/// SAM). The limit bounds the memory for a server that sends a wrong
/// length.
const MAXIMUM_MESSAGE_LENGTH: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum FramingError {
    /// The client asked for no compression
    #[error("the message is compressed")]
    Compressed,
    #[error("the message is longer than {MAXIMUM_MESSAGE_LENGTH} bytes")]
    TooLong,
}

/// The message with the prefix, not compressed
pub(super) fn encode_message(message: &[u8]) -> Result<Bytes, FramingError> {
    if message.len() > MAXIMUM_MESSAGE_LENGTH {
        return Err(FramingError::TooLong);
    }
    let length = u32::try_from(message.len()).map_err(|_| FramingError::TooLong)?;
    let mut framed = BytesMut::with_capacity(PREFIX_LENGTH + message.len());
    framed.put_u8(0);
    framed.put_u32(length);
    framed.put_slice(message);
    Ok(framed.freeze())
}

#[derive(Debug, Default)]
pub(super) struct MessageDecoder {
    buffer: BytesMut,
}

impl MessageDecoder {
    pub(super) fn push(&mut self, chunk: &[u8]) {
        self.buffer.extend_from_slice(chunk);
    }

    /// The next complete message. None until all its bytes arrived.
    pub(super) fn next_message(&mut self) -> Result<Option<Bytes>, FramingError> {
        let Some(prefix) = self.buffer.get(..PREFIX_LENGTH) else {
            return Ok(None);
        };
        if prefix[0] != 0 {
            return Err(FramingError::Compressed);
        }
        let length = usize::try_from(u32::from_be_bytes([
            prefix[1], prefix[2], prefix[3], prefix[4],
        ]))
        .map_err(|_| FramingError::TooLong)?;
        if length > MAXIMUM_MESSAGE_LENGTH {
            return Err(FramingError::TooLong);
        }
        if self.buffer.len() < PREFIX_LENGTH + length {
            return Ok(None);
        }

        self.buffer.advance(PREFIX_LENGTH);
        Ok(Some(self.buffer.split_to(length).freeze()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(message: &[u8]) -> Vec<u8> {
        encode_message(message).unwrap().to_vec()
    }

    /// HTTP/2 splits the body into DATA frames at each byte
    #[test]
    fn gives_the_messages_across_the_chunks_of_the_body() {
        let mut body = framed(b"first");
        body.extend(framed(b""));
        body.extend(framed(b"second"));
        let (start, end) = body.split_at(3);

        let mut decoder = MessageDecoder::default();
        decoder.push(start);
        assert_eq!(decoder.next_message(), Ok(None));
        decoder.push(end);
        assert_eq!(
            decoder.next_message(),
            Ok(Some(Bytes::from_static(b"first")))
        );
        assert_eq!(decoder.next_message(), Ok(Some(Bytes::new())));
        assert_eq!(
            decoder.next_message(),
            Ok(Some(Bytes::from_static(b"second")))
        );
        assert_eq!(decoder.next_message(), Ok(None));

        decoder.push(&[1, 0, 0, 0, 0]);
        assert_eq!(decoder.next_message(), Err(FramingError::Compressed));
    }
}
