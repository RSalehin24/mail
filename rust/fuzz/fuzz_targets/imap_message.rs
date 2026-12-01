//! Any bytes as a stored message: what `FETCH` says about it must be a well-formed response,
//! so nothing in a message can be read by a client as another line of the protocol.
#![no_main]

use imap_codec::ResponseCodec;
use imap_codec::decode::Decoder;
use imap_codec::encode::Encoder;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|message: &[u8]| {
    let Some(response) = mailadmin_imap::fuzzing::describe(message) else {
        return;
    };
    let wire = ResponseCodec::default().encode(&response).dump();
    match ResponseCodec::default().decode(&wire) {
        Ok((rest, _)) => assert!(rest.is_empty(), "{:?}", String::from_utf8_lossy(&wire)),
        Err(error) => panic!("{error:?}: {:?}", String::from_utf8_lossy(&wire)),
    }
});
