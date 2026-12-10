use super::*;

#[expect(
    non_snake_case,
    reason = "test name identifies the function under test"
)]
#[test]
fn TestExtract() {
    let sandbox = Sandbox::new("selection");
    let file = sandbox.0.join("sample.zip");
    write_zip(
        &file,
        &[
            (b"src/a/file", b"1234"),
            (b"src/ab/file", b"other"),
            (b"other/a/file", b"other"),
            (b"src/b", b"56"),
        ],
    );
    let cancel = AtomicBool::new(false);
    let select = ArchiveSelection::new("src".into(), [("a".into(), true), ("b".into(), false)]);
    let opts = ExtractOptions {
        selection: Some(&select),
        max_zip_output: Some(6),
        ..opts(&cancel, &|_| {})
    };
    let dest = sandbox.0.join("ok");
    let summary = extract(&file, &dest, ArchiveKind::Zip, &opts).unwrap();
    assert_eq!(summary.files, 2);
    assert_eq!(fs::read(dest.join("a/file")).unwrap(), b"1234");
    assert_eq!(fs::read(dest.join("b")).unwrap(), b"56");
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 2);
    fs::write(dest.join("b"), b"keep").unwrap();
    assert_eq!(
        extract(&file, &dest, ArchiveKind::Zip, &opts)
            .unwrap()
            .skipped_existing,
        2
    );
    assert_eq!(fs::read(dest.join("b")).unwrap(), b"keep");

    for (name, selection) in [("selected", Some(&select)), ("all", None)] {
        let dest = sandbox.0.join(name);
        let small = ExtractOptions {
            selection,
            max_zip_output: Some(5),
            ..opts
        };
        assert!(matches!(
            extract(&file, &dest, ArchiveKind::Zip, &small),
            Err(ArchiveError::ArchiveLimit)
        ));
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
    }
    let alias = sandbox.0.join("alias.zip");
    let mut zip = zip::ZipWriter::new(File::create(&alias).unwrap());
    zip.start_file("original.txt", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"sample").unwrap();
    zip.shallow_copy_file("original.txt", "alias.txt").unwrap();
    zip.finish().unwrap();
    let overlap_dest = sandbox.0.join("overlap");
    assert!(matches!(
        extract(
            &alias,
            &overlap_dest,
            ArchiveKind::Zip,
            &ExtractOptions {
                selection: None,
                max_zip_output: None,
                ..opts
            }
        ),
        Err(ArchiveError::ArchiveLimit)
    ));
    assert_eq!(fs::read_dir(overlap_dest).unwrap().count(), 0);
    // A decoder giving more bytes than advertised: the shared write path removes partial output.
    let path = dest.join("understated");
    assert!(matches!(
        write_new_file(&path, &b"1234"[..], Some(3), &mut |_| {}, &opts),
        Err(ArchiveError::ArchiveLimit)
    ));
    assert!(!path.exists());
    assert!(zip_limits::charge(&mut 0, 65 << 20, 1, u64::MAX).is_err());
    let mut full = u64::MAX;
    assert!(zip_limits::charge(&mut full, 1, 1, u64::MAX).is_err());
}

#[expect(
    non_snake_case,
    reason = "test name identifies the function under test"
)]
#[test]
fn TestBrowsePathCancellable() {
    let sandbox = Sandbox::new("browse-limits");
    let file = sandbox.0.join("tiny.zip");
    write_zip(&file, &[(b"a", b"b")]);
    let cancel = AtomicBool::new(true);
    assert!(matches!(
        browse_path_cancellable(ArchiveKind::Zip, &file, 10, &fake_big5, &cancel),
        Err(ArchiveError::Cancelled)
    ));
    cancel.store(false, Ordering::Relaxed);
    assert_eq!(
        browse_path_cancellable(ArchiveKind::Zip, &file, 10, &fake_big5, &cancel)
            .unwrap()
            .files,
        1
    );
    // Metadata-only fixtures exercise both ZIP64 limits without allocating or inflating any payload.
    for (entries, size) in [(250_001, 0), (1, 65 << 20)] {
        let bytes = split::end_records(entries, size, 0);
        fs::write(&file, bytes).unwrap();
        assert!(matches!(
            browse_path_cancellable(ArchiveKind::Zip, &file, 10, &fake_big5, &cancel),
            Err(ArchiveError::ArchiveLimit)
        ));
    }
}

#[expect(
    non_snake_case,
    reason = "test name identifies the function under test"
)]
#[test]
fn TestExtractReader() {
    let sandbox = Sandbox::new("selected-stream");
    let selection = ArchiveSelection::new("src".into(), [("report.txt".into(), false)]);
    let cancel = AtomicBool::new(false);
    let options = ExtractOptions {
        selection: Some(&selection),
        ..opts(&cancel, &|_| {})
    };
    let members = [
        ("src/report.txt", &b"kept"[..]),
        ("src/report.txt/child", b"skip"),
        ("src/report.txt.old", b"skip"),
    ];
    let mut tar = tar::Builder::new(Vec::new());
    for (name, bytes) in members {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, name, bytes).unwrap();
    }
    let tar = tar.into_inner().unwrap();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&tar).unwrap();
    let path = sandbox.0.join("stream.7z");
    write_7z(
        &path,
        members
            .iter()
            .map(|(name, data)| (sevenz_rust2::ArchiveEntry::new_file(name), data.to_vec()))
            .collect(),
        2,
    );
    for (kind, data) in [
        (ArchiveKind::Tar, tar),
        (ArchiveKind::TarGz, gz.finish().unwrap()),
        (ArchiveKind::SevenZip, fs::read(path).unwrap()),
    ] {
        let dest = sandbox.0.join(kind.label());
        fs::create_dir(&dest).unwrap();
        let summary = extract_reader(io::Cursor::new(data), &dest, kind, &options).unwrap();
        assert_eq!(summary.files, 1);
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
        assert_eq!(fs::read(dest.join("report.txt")).unwrap(), b"kept");
    }
}
