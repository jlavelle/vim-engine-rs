use vim_engine_rs::parity_vim::decode_vim_bytes;

#[test]
fn a_special_key_code_reads_as_the_key() {
    assert_eq!(
        decode_vim_bytes(&[b'a', 0x80, b'k', b'b', b'c']),
        "a\u{7f}c"
    );
}

#[test]
fn a_continuation_byte_of_80_does_not_start_a_special_key() {
    assert_eq!(decode_vim_bytes(&[0xc3, 0x80, b'k', b'b']), "\u{c0}kb");
}

#[test]
fn an_escaped_80_byte_is_kept_and_an_ignore_code_is_dropped() {
    assert_eq!(decode_vim_bytes(&[0x80, 0xfe, b'X']), "\u{fffd}");
    assert_eq!(decode_vim_bytes(&[b'a', 0x80, 0xfd, b'5', b'b']), "ab");
}
