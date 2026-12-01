#[test]
fn edid_identity() {
    let mut edid = vec![0u8; 128];
    edid[8..10].copy_from_slice(&0x0472u16.to_be_bytes());
    edid[12..16].copy_from_slice(&0x1234u32.to_le_bytes());
    edid[57] = 0xfc;
    edid[59..72].copy_from_slice(b"VG270U P\n    ");
    assert_eq!(kms::edid_identity(&edid), ["ACR".to_string(), "VG270U P".into(), "0x00001234".into()]);
    edid[75] = 0xff;
    edid[77..90].copy_from_slice(b"ABC123\n      ");
    assert_eq!(kms::edid_identity(&edid)[2], "ABC123");
}
