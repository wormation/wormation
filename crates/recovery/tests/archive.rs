use chrono::Utc;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use wormation_recovery::{Archive, Manifest, verify};

fn sample() -> Manifest {
    Manifest {
        archive: Uuid::new_v4(),
        source: Uuid::new_v4(),
        slug: "private-company".into(),
        created: Utc::now(),
        release: String::new(),
        key_id: String::new(),
        credential_keys: vec!["credential-key-id".into()],
        entries: Default::default(),
    }
}

#[test]
fn portable_file_binds_order_metadata_and_end_of_stream() {
    let key = [42; 32];
    let mut bytes = Vec::new();
    let mut writer = Archive::create(&mut bytes, &key).unwrap();
    writer.row("flows", b"private-first").unwrap();
    writer.row("flows", b"private-other").unwrap();
    let receipt = writer.finish(sample()).unwrap();
    assert_eq!(receipt.0.entries["flows"].count, 2);
    assert_eq!(receipt.1[..], Sha256::digest(&bytes)[..]);
    assert!(!bytes.windows(7).any(|s| s == b"private"));
    let mut rows = Vec::new();
    let validated = verify(bytes.as_slice(), &key, |name, row| {
        assert_eq!(name, "flows");
        rows.push(row.to_vec());
        Ok(())
    })
    .unwrap();
    assert_eq!(validated, receipt);
    assert_eq!(rows, [b"private-first", b"private-other"]);
    assert!(verify(bytes.as_slice(), &[43; 32], |_, _| Ok(())).is_err());
    let rejected = |data: &[u8]| assert!(verify(data, &key, |_, _| Ok(())).is_err());
    for offset in 0..bytes.len() {
        rejected(&bytes[..offset]);
        bytes[offset] ^= 1;
        rejected(&bytes);
        bytes[offset] ^= 1;
    }
    bytes.push(0);
    rejected(&bytes);
}

#[test]
fn disk_full_during_manifest_never_returns_a_receipt() {
    let mut storage = [0; 256];
    let mut writer = Archive::create(storage.as_mut_slice(), &[3; 32]).unwrap();
    writer.row("flows", b"fixture").unwrap();
    assert!(writer.finish(sample()).is_err());
    assert!(verify(storage.as_slice(), &[3; 32], |_, _| Ok(())).is_err());
}

#[test]
fn independent_keys_per_file_and_multi_rpc_payloads() {
    let mut first = Vec::new();
    let mut second = Vec::new();
    let manifest = sample();
    let data = vec![7; 5 << 20];
    for bytes in [&mut first, &mut second] {
        let mut writer = Archive::create(&mut *bytes, &[3; 32]).unwrap();
        writer.row("plugin_versions", &data).unwrap();
        let receipt = writer.finish(manifest.clone()).unwrap();
        assert_eq!(
            verify(bytes.as_slice(), &[3; 32], |_, row| {
                assert_eq!(row, data);
                Ok(())
            })
            .unwrap(),
            receipt
        );
    }
    assert_ne!(first, second);
}
