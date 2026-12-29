use std::io::Write;
use std::path::Path;

use flate2::write::DeflateEncoder;
use flate2::Compression;
use winstall_core::adb::{
    device_selector, parse_devices_line, parse_df_free_bytes, parse_plain_devices,
    parse_proto_text_devices, NO_SERIAL,
};
use winstall_core::apk::looks_like_package;
use winstall_core::apps::is_action_success;
use winstall_core::arsc::ArscTable;
use winstall_core::axml::{parse_axml, summarize_manifest};
use winstall_core::bundle::{
    classify_split, detect_bundle_kind, extract_language_code, select_splits, SplitSelectContext,
};
use winstall_core::compat::{describe_sdk, evaluate_compat, pick_matched_abi};
use winstall_core::installer::{
    parse_ls_l_size, sanitize_package_name, translate_install_error, Installer,
};
use winstall_core::zip::{ZipReader, FLAG_DATA_DESCRIPTOR, METHOD_DEFLATE, METHOD_STORE};
use winstall_core::{
    ApkInfo, AppAction, AppSettings, ArchBitness, BundleInfo, BundleKind, DeviceInfo, DeviceState,
    InstallOptions, ObbEntry, SplitApk, SplitKind,
};

/* ------------------------------ ZIP 构造辅助 ------------------------------ */

struct ZipItem<'a> {
    name: &'a str,
    data: &'a [u8],
    deflate: bool,
    data_descriptor: bool,
    zero_cd_sizes: bool,
}

fn build_zip(items: &[ZipItem<'_>], comment: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cds = Vec::new();

    for it in items {
        let local_off = out.len() as u32;
        let crc = crc32fast::hash(it.data);
        let payload = if it.deflate {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(it.data).unwrap();
            enc.finish().unwrap()
        } else {
            it.data.to_vec()
        };
        let method: u16 = if it.deflate { METHOD_DEFLATE } else { METHOD_STORE };
        let flags: u16 = if it.data_descriptor { FLAG_DATA_DESCRIPTOR } else { 0 };
        let name_b = it.name.as_bytes();
        let comp_sz = if it.zero_cd_sizes { 0 } else { payload.len() as u32 };
        let uncomp_sz = if it.zero_cd_sizes { 0 } else { it.data.len() as u32 };

        // LFH
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // time/date
        out.extend_from_slice(&(if it.data_descriptor { 0 } else { crc }).to_le_bytes());
        out.extend_from_slice(&(if it.data_descriptor { 0 } else { payload.len() as u32 }).to_le_bytes());
        out.extend_from_slice(&(if it.data_descriptor { 0 } else { it.data.len() as u32 }).to_le_bytes());
        out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_b);
        out.extend_from_slice(&payload);
        if it.data_descriptor {
            out.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(it.data.len() as u32).to_le_bytes());
        }

        // CDFH
        cds.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cds.extend_from_slice(&20u16.to_le_bytes());
        cds.extend_from_slice(&20u16.to_le_bytes());
        cds.extend_from_slice(&flags.to_le_bytes());
        cds.extend_from_slice(&method.to_le_bytes());
        cds.extend_from_slice(&0u32.to_le_bytes());
        cds.extend_from_slice(&crc.to_le_bytes());
        cds.extend_from_slice(&comp_sz.to_le_bytes());
        cds.extend_from_slice(&uncomp_sz.to_le_bytes());
        cds.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        cds.extend_from_slice(&0u16.to_le_bytes());
        cds.extend_from_slice(&0u16.to_le_bytes());
        cds.extend_from_slice(&0u16.to_le_bytes());
        cds.extend_from_slice(&0u16.to_le_bytes());
        cds.extend_from_slice(&0u32.to_le_bytes());
        cds.extend_from_slice(&local_off.to_le_bytes());
        cds.extend_from_slice(name_b);
    }

    let cd_start = out.len() as u32;
    let cd_size = cds.len() as u32;
    out.extend_from_slice(&cds);

    // EOCD
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_start.to_le_bytes());
    out.extend_from_slice(&(comment.len() as u16).to_le_bytes());
    out.extend_from_slice(comment);
    out
}

/* ------------------------------ 1. ZIP 回归测试 ------------------------------ */

#[test]
fn zip_empty_file_and_data_descriptor_no_double_inflate() {
    let text = b"Hello Winstall Rust! Deflate + Data Descriptor regression test payload.".repeat(32);
    // 在注释中故意塞入一个伪造的 EOCD 签名，测试 locate_eocd 不会误判
    let mut fake_comment = vec![0x50, 0x4b, 0x05, 0x06];
    fake_comment.extend_from_slice(&[0u8; 24]);

    let bytes = build_zip(
        &[
            ZipItem {
                name: "empty.txt",
                data: b"",
                deflate: false,
                data_descriptor: false,
                zero_cd_sizes: false,
            },
            ZipItem {
                name: "streamed.txt",
                data: &text,
                deflate: true,
                data_descriptor: true,
                zero_cd_sizes: true, // 强迫走边界推断，旧 TS 实现此处会二次 inflate 失败！
            },
            ZipItem {
                name: "after.bin",
                data: b"NEXT_ENTRY",
                deflate: false,
                data_descriptor: false,
                zero_cd_sizes: false,
            },
        ],
        &fake_comment,
    );

    let mut zr = ZipReader::from_bytes(bytes).expect("open zip with fake EOCD in comment");
    assert_eq!(zr.read_entry("empty.txt").unwrap(), b"");
    assert_eq!(zr.read_entry("streamed.txt").unwrap(), text);
    assert_eq!(zr.read_entry("after.bin").unwrap(), b"NEXT_ENTRY");

    // 测试 extract_to_file 流式解压 + CRC 校验
    let tmp = std::env::temp_dir().join(format!("winstall_zip_test_{}.bin", std::process::id()));
    let written = zr.extract_to_file("streamed.txt", &tmp).unwrap();
    assert_eq!(written as usize, text.len());
    assert_eq!(std::fs::read(&tmp).unwrap(), text);
    let _ = std::fs::remove_file(&tmp);
}

/* ------------------------------ 2. AXML 回归测试 ------------------------------ */

fn build_utf8_string_pool(strings: &[&str]) -> Vec<u8> {
    let mut offsets = Vec::new();
    let mut data = Vec::new();
    for s in strings {
        offsets.push(data.len() as u32);
        let b = s.as_bytes();
        let char_len = s.chars().count();
        assert!(char_len < 128 && b.len() < 128);
        data.push(char_len as u8);
        data.push(b.len() as u8);
        data.extend_from_slice(b);
        data.push(0);
    }
    while data.len() % 4 != 0 {
        data.push(0);
    }
    let header_size = 28u16;
    let strings_start = header_size as u32 + (strings.len() as u32) * 4;
    let chunk_size = strings_start + data.len() as u32;

    let mut out = Vec::new();
    out.extend_from_slice(&0x0001u16.to_le_bytes()); // RES_STRING_POOL_TYPE
    out.extend_from_slice(&header_size.to_le_bytes());
    out.extend_from_slice(&chunk_size.to_le_bytes());
    out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // styleCount
    out.extend_from_slice(&0x100u32.to_le_bytes()); // UTF8_FLAG
    out.extend_from_slice(&strings_start.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // stylesStart
    for o in offsets {
        out.extend_from_slice(&o.to_le_bytes());
    }
    out.extend_from_slice(&data);
    out
}

#[test]
fn axml_64bit_version_code_and_namespace_isolation() {
    // 构造一个包含 android:versionCode, android:versionCodeMajor, android:name 与 app:name 的 AXML
    let strings = [
        "http://schemas.android.com/apk/res/android", // 0
        "http://schemas.android.com/apk/res-auto",    // 1
        "versionCode",                                // 2 -> res 0x0101021b
        "versionCodeMajor",                           // 3 -> res 0x01010576
        "name",                                       // 4 -> res 0x01010003
        "manifest",                                   // 5
        "package",                                    // 6
        "com.example.demo",                           // 7
        "application",                                // 8
        "activity",                                   // 9
        "com.example.RealMain",                       // 10
        "com.wrong.CustomAttr",                       // 11
    ];
    let sp = build_utf8_string_pool(&strings);

    // ResourceMap chunk (前 5 个字符串对应 resId)
    let res_ids: [u32; 5] = [0, 0, 0x0101_021b, 0x0101_0576, 0x0101_0003];
    let mut rmap = Vec::new();
    rmap.extend_from_slice(&0x0180u16.to_le_bytes());
    rmap.extend_from_slice(&8u16.to_le_bytes());
    rmap.extend_from_slice(&((8 + res_ids.len() * 4) as u32).to_le_bytes());
    for id in res_ids {
        rmap.extend_from_slice(&id.to_le_bytes());
    }

    let make_start = |name_idx: u32, attrs: &[(u32, u32, u32, u8, u32)]| -> Vec<u8> {
        let mut c = Vec::new();
        let sz = 16 + 20 + attrs.len() * 20;
        c.extend_from_slice(&0x0102u16.to_le_bytes());
        c.extend_from_slice(&16u16.to_le_bytes());
        c.extend_from_slice(&(sz as u32).to_le_bytes());
        c.extend_from_slice(&1u32.to_le_bytes()); // line
        c.extend_from_slice(&0xffff_ffffu32.to_le_bytes()); // comment
        c.extend_from_slice(&0xffff_ffffu32.to_le_bytes()); // ns
        c.extend_from_slice(&name_idx.to_le_bytes());
        c.extend_from_slice(&20u16.to_le_bytes()); // attrStart
        c.extend_from_slice(&20u16.to_le_bytes()); // attrSize
        c.extend_from_slice(&(attrs.len() as u16).to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes());
        c.extend_from_slice(&0u16.to_le_bytes());
        for &(ns, an, raw, dtype, data) in attrs {
            c.extend_from_slice(&ns.to_le_bytes());
            c.extend_from_slice(&an.to_le_bytes());
            c.extend_from_slice(&raw.to_le_bytes());
            c.extend_from_slice(&8u16.to_le_bytes());
            c.push(0);
            c.push(dtype);
            c.extend_from_slice(&data.to_le_bytes());
        }
        c
    };

    let make_end = |name_idx: u32| -> Vec<u8> {
        let mut c = Vec::new();
        c.extend_from_slice(&0x0103u16.to_le_bytes());
        c.extend_from_slice(&16u16.to_le_bytes());
        c.extend_from_slice(&24u32.to_le_bytes());
        c.extend_from_slice(&1u32.to_le_bytes());
        c.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
        c.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
        c.extend_from_slice(&name_idx.to_le_bytes());
        c
    };

    let mut body = Vec::new();
    body.extend_from_slice(&sp);
    body.extend_from_slice(&rmap);
    // <manifest package="com.example.demo" android:versionCode="42" android:versionCodeMajor="2">
    body.extend_from_slice(&make_start(
        5,
        &[
            (0xffff_ffff, 6, 7, 0x03, 7),
            (0, 2, 0xffff_ffff, 0x10, 42),
            (0, 3, 0xffff_ffff, 0x10, 2),
        ],
    ));
    // <activity android:name="com.example.RealMain" app:name="com.wrong.CustomAttr" />
    body.extend_from_slice(&make_start(
        9,
        &[
            (0, 4, 10, 0x03, 10),
            (1, 4, 11, 0x03, 11), // 故意排在后面，测试不会覆盖 android:name！
        ],
    ));
    body.extend_from_slice(&make_end(9));
    body.extend_from_slice(&make_end(5));

    let mut doc = Vec::new();
    doc.extend_from_slice(&0x0003u16.to_le_bytes());
    doc.extend_from_slice(&8u16.to_le_bytes());
    doc.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
    doc.extend_from_slice(&body);

    let root = parse_axml(&doc).expect("parse synthetic AXML");
    let summary = summarize_manifest(&root);
    assert_eq!(summary.package_name.as_deref(), Some("com.example.demo"));
    // 完整 64 位 versionCode = (2 << 32) | 42
    assert_eq!(summary.version_code, Some((2u64 << 32) | 42));

    let act = root.find_element("activity").unwrap();
    assert_eq!(
        act.attr_string("name").as_deref(),
        Some("com.example.RealMain"),
        "app:name 不得覆盖 android:name"
    );
}

#[test]
fn axml_malformed_huge_string_count_does_not_panic() {
    let mut doc = Vec::new();
    doc.extend_from_slice(&0x0003u16.to_le_bytes());
    doc.extend_from_slice(&8u16.to_le_bytes());
    doc.extend_from_slice(&44u32.to_le_bytes());
    // 恶意的 string_count = 0xFFFFFFFF
    doc.extend_from_slice(&0x0001u16.to_le_bytes());
    doc.extend_from_slice(&28u16.to_le_bytes());
    doc.extend_from_slice(&36u32.to_le_bytes());
    doc.extend_from_slice(&0xffff_ffffu32.to_le_bytes());
    doc.extend_from_slice(&0u32.to_le_bytes());
    doc.extend_from_slice(&0x100u32.to_le_bytes());
    doc.extend_from_slice(&28u32.to_le_bytes());
    doc.extend_from_slice(&0u32.to_le_bytes());
    doc.extend_from_slice(&[0u8; 8]);
    assert!(parse_axml(&doc).is_err());
}

/* ------------------------------ 3. ARSC COMPACT 回归测试 ------------------------------ */

#[test]
fn arsc_compact_entry_and_empty_string_int() {
    let global_sp = build_utf8_string_pool(&["微信", ""]);

    // 构造一个 ResTable_type，包含 2 个 AOSP FLAG_COMPACT (0x0008) 条目：
    // entry 0 -> TYPE_STRING (0x03), data = 0 ("微信")
    // entry 1 -> TYPE_STRING (0x03), data = 1 ("")
    let mut type_chunk = Vec::new();
    let header_size = 20u16 + 16u16; // 20 + config(16 bytes)
    let entry_count = 2u32;
    let offsets_size = entry_count * 4;
    let entries_start = header_size as u32 + offsets_size;
    let entries_bytes = 2 * 8u32; // 每个 compact entry 8 字节
    let chunk_size = entries_start + entries_bytes;

    type_chunk.extend_from_slice(&0x0201u16.to_le_bytes()); // RES_TABLE_TYPE_TYPE
    type_chunk.extend_from_slice(&header_size.to_le_bytes());
    type_chunk.extend_from_slice(&chunk_size.to_le_bytes());
    type_chunk.push(1); // type_id = 1
    type_chunk.push(0); // flags = 0
    type_chunk.extend_from_slice(&0u16.to_le_bytes());
    type_chunk.extend_from_slice(&entry_count.to_le_bytes());
    type_chunk.extend_from_slice(&entries_start.to_le_bytes());
    // config (16 bytes, all zero => default)
    type_chunk.extend_from_slice(&16u32.to_le_bytes());
    type_chunk.extend_from_slice(&[0u8; 12]);
    // offsets: [0, 8]
    type_chunk.extend_from_slice(&0u32.to_le_bytes());
    type_chunk.extend_from_slice(&8u32.to_le_bytes());
    // compact entry 0: key=0, flags=(TYPE_STRING << 8) | FLAG_COMPACT, data=0
    type_chunk.extend_from_slice(&0u16.to_le_bytes());
    type_chunk.extend_from_slice(&(((0x03u16) << 8) | 0x0008).to_le_bytes());
    type_chunk.extend_from_slice(&0u32.to_le_bytes());
    // compact entry 1: key=1, flags=(TYPE_STRING << 8) | FLAG_COMPACT, data=1 ("")
    type_chunk.extend_from_slice(&1u16.to_le_bytes());
    type_chunk.extend_from_slice(&(((0x03u16) << 8) | 0x0008).to_le_bytes());
    type_chunk.extend_from_slice(&1u32.to_le_bytes());

    // ResTable_package (header 288 bytes)
    let mut pkg_chunk = Vec::new();
    let pkg_header = 288u16;
    let pkg_size = pkg_header as u32 + type_chunk.len() as u32;
    pkg_chunk.extend_from_slice(&0x0200u16.to_le_bytes());
    pkg_chunk.extend_from_slice(&pkg_header.to_le_bytes());
    pkg_chunk.extend_from_slice(&pkg_size.to_le_bytes());
    pkg_chunk.extend_from_slice(&0x7fu32.to_le_bytes()); // package id 0x7f
    pkg_chunk.extend_from_slice(&vec![0u8; (pkg_header as usize) - 12]);
    pkg_chunk.extend_from_slice(&type_chunk);

    // ResTable root (12 byte header)
    let mut table_bytes = Vec::new();
    let total_size = 12 + global_sp.len() + pkg_chunk.len();
    table_bytes.extend_from_slice(&0x0002u16.to_le_bytes());
    table_bytes.extend_from_slice(&12u16.to_le_bytes());
    table_bytes.extend_from_slice(&(total_size as u32).to_le_bytes());
    table_bytes.extend_from_slice(&1u32.to_le_bytes()); // packageCount
    table_bytes.extend_from_slice(&global_sp);
    table_bytes.extend_from_slice(&pkg_chunk);

    let arsc = ArscTable::parse(&table_bytes).expect("parse synthetic ARSC");
    assert_eq!(arsc.get_string(0x7f01_0000).as_deref(), Some("微信"));
    // 修复：空字符串资源不得被解析为整数 0
    assert_eq!(arsc.get_int(0x7f01_0001), None);
}

/* ------------------------------ 4. 分包与兼容性回归测试 ------------------------------ */

fn make_split(entry: &str, size: u64) -> SplitApk {
    let c = classify_split(entry);
    SplitApk {
        entry_name: entry.to_string(),
        size,
        raw_size: size,
        kind: c.kind,
        config: c.config,
        abi: c.abi,
        selected: false,
    }
}

#[test]
fn bundle_apkm_bcp47_and_feature_module_fixes() {
    // .apkm 全链路支持
    assert!(looks_like_package(Path::new("app.apkm")));
    assert!(looks_like_package(Path::new("app.APKM")));
    assert_eq!(detect_bundle_kind(Path::new("app.apkm"), &[]), BundleKind::Apkm);

    // BCP-47 b+zh+Hans+CN 提取 zh 而非 "b"
    assert_eq!(extract_language_code("b+zh+Hans+CN"), "zh");
    assert_eq!(extract_language_code("zh_rCN"), "zh");
    assert_eq!(extract_language_code("in"), "id");

    // 两位非语言功能模块（vr / tv / ui）不被误判为语言分包
    assert_eq!(classify_split("split_vr.apk").kind, SplitKind::Other);
    assert_eq!(classify_split("split_tv.apk").kind, SplitKind::Other);
    assert_eq!(classify_split("split_ui.apk").kind, SplitKind::Other);
    assert_eq!(classify_split("com.tencent.mm.apk").kind, SplitKind::Other);
    assert_eq!(classify_split("split_config.b+zh+Hans.apk").kind, SplitKind::Language);

    // 语言分包选择：b+zh+Hans 在 zh-CN 设备上必须被选中
    let splits = vec![
        make_split("base.apk", 100),
        make_split("split_config.arm64_v8a.apk", 50),
        make_split("split_config.b+zh+Hans.apk", 5),
        make_split("split_config.fr.apk", 5),
        make_split("split_vr.apk", 10),
    ];
    let sel = select_splits(
        &splits,
        &SplitSelectContext {
            abi_list: &["arm64-v8a".into()],
            density_dpi: Some(480),
            locale: Some("zh-CN"),
        },
    );
    assert!(sel.error.is_none());
    let picked: Vec<&str> = sel
        .splits
        .iter()
        .filter(|s| s.selected)
        .map(|s| s.entry_name.as_str())
        .collect();
    assert!(picked.contains(&"base.apk"));
    assert!(picked.contains(&"split_config.arm64_v8a.apk"));
    assert!(picked.contains(&"split_config.b+zh+Hans.apk"));
    assert!(picked.contains(&"split_vr.apk"));
    assert!(!picked.contains(&"split_config.fr.apk"));

    // ABI 回退一致性：armeabi 分包可在 armeabi-v7a 设备运行
    let legacy_splits = vec![
        make_split("base.apk", 100),
        make_split("split_config.armeabi.apk", 20),
    ];
    let sel_fb = select_splits(
        &legacy_splits,
        &SplitSelectContext {
            abi_list: &["armeabi-v7a".into()],
            density_dpi: None,
            locale: None,
        },
    );
    assert!(sel_fb.error.is_none());
    assert_eq!(sel_fb.matched_abi.as_deref(), Some("armeabi"));
}

fn fake_device(state: DeviceState, enriched: bool) -> DeviceInfo {
    let mut d = DeviceInfo::blank(
        "DEV1".into(),
        "DEV1".into(),
        false,
        state,
        Some("Pixel".into()),
        None,
        None,
        None,
    );
    d.enriched = enriched;
    if enriched {
        d.android_release = Some("14".into());
        d.sdk_int = Some(34);
        d.abi = Some("arm64-v8a".into());
        d.abi_list = vec!["arm64-v8a".into(), "armeabi-v7a".into()];
        d.abi_list_64 = vec!["arm64-v8a".into()];
        d.abi_list_32 = vec!["armeabi-v7a".into()];
        d.bitness = ArchBitness::Both;
        d.storage_free_bytes = Some(4_000_000_000);
    }
    d
}

fn fake_apk() -> ApkInfo {
    ApkInfo {
        file_path: "test.apk".into(),
        file_name: "test.apk".into(),
        file_size: 10_000_000,
        package_name: Some("com.example.app".into()),
        version_name: Some("1.0".into()),
        version_code: Some(1),
        min_sdk: Some(21),
        target_sdk: Some(34),
        compile_sdk: Some(34),
        app_label: Some("Demo".into()),
        icon: None,
        native_abis: vec!["arm64-v8a".into()],
        has_native_libs: true,
        debuggable: false,
        test_only: false,
        is_split: false,
        permissions: Vec::new(),
        launchable_activity: None,
        parse_error: None,
        bundle_kind: BundleKind::Apk,
        bundle: None,
    }
}

#[test]
fn compat_connecting_and_unenriched_and_obb_storage() {
    let apk = fake_apk();

    // 1. Connecting 状态不可安装（修复旧版 installable = true 的矛盾）
    let dev_conn = fake_device(DeviceState::Connecting, false);
    let r_conn = evaluate_compat(Some(&apk), Some(&dev_conn));
    assert!(!r_conn.installable);

    // 2. 尚未 enriched 时不闪现红色 abi-mismatch
    let dev_loading = fake_device(DeviceState::Device, false);
    let r_load = evaluate_compat(Some(&apk), Some(&dev_loading));
    assert!(!r_load.installable);
    assert!(!r_load.issues.iter().any(|i| i.code == "abi-mismatch"));

    // 3. OBB 体积计入存储空间预检
    let mut xapk = fake_apk();
    xapk.bundle_kind = BundleKind::Xapk;
    xapk.bundle = Some(BundleInfo {
        kind: BundleKind::Xapk,
        splits: vec![make_split("base.apk", 10_000_000)],
        obb_files: vec![ObbEntry {
            entry_name: "Android/obb/com.example.app/main.obb".into(),
            raw_size: 2_000_000_000, // 2GB -> 3x = 6GB > 4GB free
        }],
        warning: None,
        error: None,
    });
    let dev_ok = fake_device(DeviceState::Device, true);
    let r_obb = evaluate_compat(Some(&xapk), Some(&dev_ok));
    assert!(r_obb.issues.iter().any(|i| i.code == "storage"));

    // 4. API 6 / API 12 补全
    assert_eq!(describe_sdk(Some(6), None), "Android 2.0.1 (API 6)");
    assert_eq!(describe_sdk(Some(12), None), "Android 3.1 (API 12)");
    assert_eq!(
        pick_matched_abi(&["armeabi-v7a".into(), "arm64-v8a".into()], &["arm64-v8a".into(), "armeabi-v7a".into()]).as_deref(),
        Some("arm64-v8a")
    );
}

/* ------------------------------ 5. ADB / Installer / Apps 回归测试 ------------------------------ */

#[test]
fn adb_parsers_no_serial_and_wrapped_df() {
    let proto = "device {\r\n  state: DEVICE\r\n  product: \"K99\"\r\n  model: \"K99\"\r\n  device: \"K99\"\r\n  connection_type: USB\r\n  transport_id: 2\r\n}\r\n";
    let p1 = parse_proto_text_devices(proto);
    assert_eq!(p1.len(), 1);
    assert_eq!(p1[0].serial, NO_SERIAL);
    assert!(p1[0].serial_missing);
    assert_eq!(p1[0].id, "transport-2");
    assert_eq!(p1[0].state, DeviceState::Device);

    let p2 = parse_plain_devices("(no serial number)\tdevice\r\n");
    assert_eq!(p2[0].serial, NO_SERIAL);
    assert_eq!(p2[0].state, DeviceState::Device);

    let p3 = parse_devices_line("(no serial number)     device product:K99 model:K99 device:K99 transport_id:2").unwrap();
    assert_eq!(p3.id, "transport-2");
    assert_eq!(p3.transport_id.as_deref(), Some("2"));
    assert_eq!(
        device_selector(&p3.serial, p3.serial_missing, p3.transport_id.as_deref()),
        vec!["-t", "2"]
    );

    // df 输出：Android 5.x 人类可读
    let df5 = "Filesystem               Size     Used     Free   Blksize\r\r\n/data                    1.1G   161.1M   917.0M   4096\r\r\n";
    assert_eq!(parse_df_free_bytes(df5), Some((917.0 * 1024.0 * 1024.0) as u64));

    // df 输出：长设备名换行折行（旧版 TS 会错位返回 None！）
    let df_wrapped = "Filesystem           1K-blocks    Used Available Use% Mounted on\n/dev/block/platform/soc/1da4000.ufshc/by-name/userdata\n                      11534336  123456  10300000  11% /data\n";
    assert_eq!(parse_df_free_bytes(df_wrapped), Some(10_300_000 * 1024));
}

#[test]
fn installer_security_and_ls_parsing_and_root_guard() {
    // 禁止 shell 注入
    assert_eq!(sanitize_package_name("com.tencent.mm").as_deref(), Some("com.tencent.mm"));
    assert_eq!(sanitize_package_name("com.evil; rm -rf /"), None);
    assert_eq!(sanitize_package_name("com.evil$(id)"), None);
    assert_eq!(sanitize_package_name(""), None);

    // ls -l 兼容 2 字段日期与 3 字段日期
    let ls_android5 = "-rw-rw-rw- shell shell 123456 2026-01-01 12:00 /data/local/tmp/a.apk\r\r\n";
    let ls_modern = "-rw-rw-rw- 1 shell shell 654321 2026-01-01 12:00 /data/local/tmp/a.apk\n";
    let ls_bsd = "-rw-r--r-- 1 shell shell 987654 Jan 12 08:30 /data/local/tmp/a.apk\n";
    assert_eq!(parse_ls_l_size(ls_android5), Some(123456));
    assert_eq!(parse_ls_l_size(ls_modern), Some(654321));
    assert_eq!(parse_ls_l_size(ls_bsd), Some(987654));

    // 关闭 root_install 时，to_install_options() 强制关闭 root_force_uninstall
    let settings = AppSettings {
        root_install: false,
        root_force_uninstall: true,
        ..AppSettings::default()
    };
    assert!(!settings.to_install_options().root_force_uninstall);

    // -g 仅在 API >= 23 添加
    let mut d22 = fake_device(DeviceState::Device, true);
    d22.sdk_int = Some(22);
    let args22 = Installer::build_install_args(&d22, &InstallOptions::default(), "/data/local/tmp/x.apk");
    assert!(!args22.contains(&"-g".to_string()));

    let d33 = fake_device(DeviceState::Device, true);
    let args33 = Installer::build_install_args(&d33, &InstallOptions::default(), "/data/local/tmp/x.apk");
    assert!(args33.contains(&"-g".to_string()));

    // 错误翻译
    let (title, _) = translate_install_error("Failure [INSTALL_FAILED_USER_RESTRICTED: Install canceled by user]");
    assert_eq!(title, "系统限制了安装");
}

#[test]
fn app_manager_multiline_failure_and_monkey_detection() {
    // 非首行 Failure 必须判为失败
    let multiline = "Warning: something\nFailure [DELETE_FAILED_INTERNAL_ERROR]\n";
    assert!(!is_action_success(AppAction::Uninstall, Some(0), multiline));

    // monkey 无可启动界面退出码为 0，也必须判为失败
    let monkey_fail = "  bash arg: -p\n** No activities found to run, monkey aborted.\n";
    assert!(!is_action_success(AppAction::Launch, Some(0), monkey_fail));

    assert!(is_action_success(AppAction::Uninstall, Some(0), "Success\n"));
}
