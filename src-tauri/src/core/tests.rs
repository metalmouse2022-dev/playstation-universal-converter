use crate::core::disc_formats::{
    ccd_to_cue, decompress_ecm, encode_ecm_raw_only, extract_nrg, parse_cue_referenced_files,
    strip_mdf_2448_to_2352,
};
use crate::core::disc_probe::{detect_disc_groups, probe_single_file, ContainerFormat, Platform};
use crate::core::game_artwork::{open_game_artwork, save_game_artwork};
use crate::core::job_runner::cleanup_job_temp_with_retry;
use crate::core::runtime::ensure_embedded_tools;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

fn make_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ps_convert_test_{tag}_{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn build_param_sfo(title: &str, disc_id: &str) -> Vec<u8> {
    let entries = [("DISC_ID", disc_id), ("TITLE", title)];
    let mut keys = Vec::new();
    let mut data = Vec::new();
    let mut idx = Vec::new();
    for (k, v) in entries {
        let k_off = keys.len() as u16;
        keys.extend_from_slice(k.as_bytes());
        keys.push(0);
        let d_off = data.len() as u32;
        let vb = v.as_bytes();
        data.extend_from_slice(vb);
        data.push(0);
        let pad = (4 - (data.len() % 4)) % 4;
        data.resize(data.len() + pad, 0);
        let d_len = (vb.len() + 1) as u32;
        let max_len = d_len + pad as u32;
        idx.push((k_off, d_len, max_len, d_off));
    }
    let k_pad = (4 - (keys.len() % 4)) % 4;
    keys.resize(keys.len() + k_pad, 0);

    let header_len = 20 + idx.len() * 16;
    let key_table_start = header_len as u32;
    let data_table_start = key_table_start + keys.len() as u32;

    let mut out = Vec::new();
    out.extend_from_slice(b"\0PSF");
    out.extend_from_slice(&0x0000_0101u32.to_le_bytes());
    out.extend_from_slice(&key_table_start.to_le_bytes());
    out.extend_from_slice(&data_table_start.to_le_bytes());
    out.extend_from_slice(&(idx.len() as u32).to_le_bytes());
    for (k_off, d_len, max_len, d_off) in idx {
        out.extend_from_slice(&k_off.to_le_bytes());
        out.extend_from_slice(&0x0204u16.to_le_bytes());
        out.extend_from_slice(&d_len.to_le_bytes());
        out.extend_from_slice(&max_len.to_le_bytes());
        out.extend_from_slice(&d_off.to_le_bytes());
    }
    out.extend_from_slice(&keys);
    out.extend_from_slice(&data);
    out
}

fn dir_record(name: &str, lba: u32, size: u32, is_dir: bool) -> Vec<u8> {
    let nb = name.as_bytes();
    let len = 33 + nb.len() + if nb.len() % 2 == 0 { 1 } else { 0 };
    let mut rec = vec![0u8; len];
    rec[0] = len as u8;
    rec[2..6].copy_from_slice(&lba.to_le_bytes());
    rec[6..10].copy_from_slice(&lba.to_be_bytes());
    rec[10..14].copy_from_slice(&size.to_le_bytes());
    rec[14..18].copy_from_slice(&size.to_be_bytes());
    rec[25] = if is_dir { 2 } else { 0 };
    rec[28] = 1;
    rec[31] = 1;
    rec[32] = nb.len() as u8;
    rec[33..33 + nb.len()].copy_from_slice(nb);
    rec
}

fn build_synthetic_iso(kind: &str) -> Vec<u8> {
    // Sectors: 16 = PVD, 17 = VDT, 18 = Root dir, 19 = PSP_GAME / PS3_GAME dir, 20 = payload
    let total_sectors = 32usize;
    let mut iso = vec![0u8; total_sectors * 2048];

    // PVD at sector 16
    let pvd = &mut iso[16 * 2048..17 * 2048];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pvd[80..84].copy_from_slice(&(total_sectors as u32).to_le_bytes());
    pvd[84..88].copy_from_slice(&(total_sectors as u32).to_be_bytes());
    pvd[128..130].copy_from_slice(&2048u16.to_le_bytes());
    pvd[130..132].copy_from_slice(&2048u16.to_be_bytes());
    let root_rec = dir_record("\0", 18, 2048, true);
    pvd[156..156 + root_rec.len()].copy_from_slice(&root_rec);

    // VDT at sector 17
    iso[17 * 2048] = 255;
    iso[17 * 2048 + 1..17 * 2048 + 6].copy_from_slice(b"CD001");
    iso[17 * 2048 + 6] = 1;

    match kind {
        "psp" => {
            let mut root = dir_record("\0", 18, 2048, true);
            root.extend(dir_record("\x01", 18, 2048, true));
            root.extend(dir_record("PSP_GAME", 19, 2048, true));
            iso[18 * 2048..18 * 2048 + root.len()].copy_from_slice(&root);

            let sfo = build_param_sfo("Test PSP Game", "ULJM-05800");
            let icon = b"\x89PNG\r\n\x1a\nICON_ORIG".to_vec();
            let mut sub = dir_record("\0", 19, 2048, true);
            sub.extend(dir_record("\x01", 18, 2048, true));
            sub.extend(dir_record("ICON0.PNG;1", 21, icon.len() as u32, false));
            sub.extend(dir_record("PARAM.SFO;1", 20, sfo.len() as u32, false));
            iso[19 * 2048..19 * 2048 + sub.len()].copy_from_slice(&sub);
            iso[20 * 2048..20 * 2048 + sfo.len()].copy_from_slice(&sfo);
            iso[21 * 2048..21 * 2048 + icon.len()].copy_from_slice(&icon);
        }
        "ps1" => {
            let cnf = b"BOOT = cdrom:\\SLUS_005.51;1\r\nTCB = 4\r\n";
            let mut root = dir_record("\0", 18, 2048, true);
            root.extend(dir_record("\x01", 18, 2048, true));
            root.extend(dir_record("SYSTEM.CNF;1", 20, cnf.len() as u32, false));
            iso[18 * 2048..18 * 2048 + root.len()].copy_from_slice(&root);
            iso[20 * 2048..20 * 2048 + cnf.len()].copy_from_slice(cnf);
        }
        "ps2_cd" => {
            let cnf = b"BOOT2 = cdrom0:\\SLUS_203.12;1\r\nVER = 1.00\r\n";
            let mut root = dir_record("\0", 18, 2048, true);
            root.extend(dir_record("\x01", 18, 2048, true));
            root.extend(dir_record("SYSTEM.CNF;1", 20, cnf.len() as u32, false));
            iso[18 * 2048..18 * 2048 + root.len()].copy_from_slice(&root);
            iso[20 * 2048..20 * 2048 + cnf.len()].copy_from_slice(cnf);
        }
        "ps3_enc" => {
            // Encrypted region table at sector 0
            iso[0..4].copy_from_slice(&1u32.to_be_bytes());
            iso[8..12].copy_from_slice(&0u32.to_be_bytes());
            iso[12..16].copy_from_slice(&20u32.to_be_bytes());
            iso[2048..2060].copy_from_slice(b"PlayStation3");
            let sfb = b"TITLE_ID=BLUS-30001\0";
            let mut root = dir_record("\0", 18, 2048, true);
            root.extend(dir_record("\x01", 18, 2048, true));
            root.extend(dir_record("PS3_DISC.SFB;1", 20, sfb.len() as u32, false));
            iso[18 * 2048..18 * 2048 + root.len()].copy_from_slice(&root);
            iso[20 * 2048..20 * 2048 + sfb.len()].copy_from_slice(sfb);
        }
        _ => {}
    }
    iso
}

fn build_synthetic_pbp(psar_magic: &[u8], icon: &[u8], bg: &[u8]) -> Vec<u8> {
    let sfo = build_param_sfo("Test PBP Title", "SCUS-94163");
    let mut out = vec![0u8; 40];
    out[0..4].copy_from_slice(b"\0PBP");
    out[4..8].copy_from_slice(&0x0001_0000u32.to_le_bytes());

    let slots: [&[u8]; 8] = [
        &sfo,
        icon,
        &[],
        &[],
        bg,
        &[],
        b"DATA_PSP",
        psar_magic,
    ];
    for (i, payload) in slots.iter().enumerate() {
        let off = out.len() as u32;
        out[8 + i * 4..12 + i * 4].copy_from_slice(&off.to_le_bytes());
        out.extend_from_slice(payload);
    }
    out
}

#[test]
fn test_disc_probe_all_platforms() {
    let dir = make_temp_dir("probe");

    // PSP ISO
    let psp_path = dir.join("game_psp.iso");
    fs::write(&psp_path, build_synthetic_iso("psp")).unwrap();
    let psp = probe_single_file(&psp_path);
    assert_eq!(psp.platform, Platform::Psp);
    assert_eq!(psp.title.as_deref(), Some("Test PSP Game"));
    assert_eq!(psp.disc_id.as_deref(), Some("ULJM-05800"));
    assert!(psp.available_targets.contains(&"cso".to_string()));
    assert!(psp.available_targets.contains(&"zso".to_string()));

    // PS1 ISO
    let ps1_path = dir.join("game_ps1.iso");
    fs::write(&ps1_path, build_synthetic_iso("ps1")).unwrap();
    let ps1 = probe_single_file(&ps1_path);
    assert_eq!(ps1.platform, Platform::Ps1);
    assert_eq!(ps1.disc_id.as_deref(), Some("SLUS-00551"));
    assert!(ps1.available_targets.contains(&"pbp".to_string()));

    // 3. PS2 CD ISO (MODE1/2352 raw disc is PS2 CD; 2048B ISO is PS2 DVD)
    let ps2_path = dir.join("game_ps2.iso");
    fs::write(&ps2_path, build_synthetic_iso("ps2_cd")).unwrap();
    let ps2 = probe_single_file(&ps2_path);
    assert_eq!(ps2.platform, Platform::Ps2Dvd);
    assert_eq!(ps2.disc_id.as_deref(), Some("SLUS-20312"));

    // PS3 encrypted ISO
    let ps3_path = dir.join("game_ps3.iso");
    fs::write(&ps3_path, build_synthetic_iso("ps3_enc")).unwrap();
    let ps3 = probe_single_file(&ps3_path);
    assert_eq!(ps3.platform, Platform::Ps3);
    assert!(ps3.is_encrypted);
    assert_eq!(ps3.recommended_target.as_deref(), Some("ps3_decrypt_iso"));

    // PS1 & PSP PBP
    let pbp_ps1 = dir.join("ps1.pbp");
    fs::write(&pbp_ps1, build_synthetic_pbp(b"PSISOIMG00000000", b"ICON", b"BG")).unwrap();
    let r_ps1_pbp = probe_single_file(&pbp_ps1);
    assert_eq!(r_ps1_pbp.format, ContainerFormat::PbpPs1);
    assert_eq!(r_ps1_pbp.platform, Platform::Ps1);

    let pbp_psp = dir.join("psp.pbp");
    fs::write(&pbp_psp, build_synthetic_pbp(b"NPUMDIMG00000000", b"ICON", b"BG")).unwrap();
    let r_psp_pbp = probe_single_file(&pbp_psp);
    assert_eq!(r_psp_pbp.format, ContainerFormat::PbpPsp);
    assert_eq!(r_psp_pbp.platform, Platform::Psp);

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn test_disc_groups_and_cue_refs() {
    let dir = make_temp_dir("groups");
    let iso_bytes = build_synthetic_iso("ps1");
    let p1 = dir.join("FF7 (Disc 1).iso");
    let p2 = dir.join("FF7 (Disc 2).iso");
    let p3 = dir.join("FF7 (Disc 3).iso");
    fs::write(&p1, &iso_bytes).unwrap();
    fs::write(&p2, &iso_bytes).unwrap();
    fs::write(&p3, &iso_bytes).unwrap();

    let mut infos = vec![probe_single_file(&p1), probe_single_file(&p2), probe_single_file(&p3)];
    detect_disc_groups(&mut infos);
    assert!(infos[0].disc_group_id.is_some());
    assert_eq!(infos[0].disc_group_id, infos[1].disc_group_id);
    assert_eq!(infos[1].disc_group_id, infos[2].disc_group_id);
    assert_eq!(infos[0].disc_total, Some(3));

    let cue_p = dir.join("test.cue");
    fs::write(&cue_p, "FILE \"track 1.bin\" BINARY\r\nFILE \"track 2.bin\" BINARY\r\n").unwrap();
    let refs = parse_cue_referenced_files(&cue_p);
    assert_eq!(refs.len(), 2);

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn test_uncommon_formats_ecm_ccd_mdf_nrg() {
    let dir = make_temp_dir("formats");
    let cancel = AtomicBool::new(false);

    // 1. ECM round-trip with EDC verification
    let payload = build_synthetic_iso("ps1");
    let ecm_bytes = encode_ecm_raw_only(&payload);
    let ecm_path = dir.join("game.iso.ecm");
    let ecm_out = dir.join("game_out.iso");
    fs::write(&ecm_path, &ecm_bytes).unwrap();
    let probed_ecm = probe_single_file(&ecm_path);
    assert_eq!(probed_ecm.format, ContainerFormat::Ecm);
    assert_eq!(probed_ecm.platform, Platform::Ps1);
    decompress_ecm(&ecm_path, &ecm_out, |_| {}, &cancel).unwrap();
    assert_eq!(fs::read(&ecm_out).unwrap(), payload);

    // 2. CloneCD .ccd -> .cue
    let ccd_path = dir.join("disc.ccd");
    fs::write(
        &ccd_path,
        "[Entry 0]\nPoint=0x01\nControl=0x04\nPLBA=0\n[Entry 1]\nPoint=0x02\nControl=0x00\nPLBA=1500\n",
    )
    .unwrap();
    let cue_out = dir.join("disc.cue");
    ccd_to_cue(&ccd_path, "disc.img", "MODE2/2352", &cue_out).unwrap();
    let cue_text = fs::read_to_string(&cue_out).unwrap();
    assert!(cue_text.contains("TRACK 01 MODE2/2352"));
    assert!(cue_text.contains("TRACK 02 AUDIO"));

    // 3. MDF 2448 -> 2352 strip
    let mdf_path = dir.join("raw.mdf");
    let mut mdf_data = vec![0u8; 2448 * 2];
    mdf_data[0..4].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF]);
    mdf_data[2448..2452].copy_from_slice(&[0x11, 0x22, 0x33, 0x44]);
    fs::write(&mdf_path, &mdf_data).unwrap();
    let mdf_out = dir.join("raw.bin");
    strip_mdf_2448_to_2352(&mdf_path, &mdf_out, |_| {}, &cancel).unwrap();
    let stripped = fs::read(&mdf_out).unwrap();
    assert_eq!(stripped.len(), 2352 * 2);
    assert_eq!(&stripped[0..4], &[0x00, 0xFF, 0xFF, 0xFF]);
    assert_eq!(&stripped[2352..2356], &[0x11, 0x22, 0x33, 0x44]);

    // 4. Nero NRG classic 300KB DAO header extraction
    let nrg_path = dir.join("nero.nrg");
    let mut nrg_f = File::create(&nrg_path).unwrap();
    nrg_f.write_all(&vec![0u8; 307_200]).unwrap();
    let nrg_iso = build_synthetic_iso("psp");
    nrg_f.write_all(&nrg_iso).unwrap();
    drop(nrg_f);
    let probed_nrg = probe_single_file(&nrg_path);
    assert_eq!(probed_nrg.format, ContainerFormat::Nrg);
    assert_eq!(probed_nrg.platform, Platform::Psp);
    let nrg_out = dir.join("nrg_out.iso");
    extract_nrg(&nrg_path, &nrg_out, |_| {}, &cancel).unwrap();
    assert_eq!(fs::read(&nrg_out).unwrap(), nrg_iso);

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn test_game_artwork_lossless_iso_and_pbp() {
    let dir = make_temp_dir("art");

    // Test PSP ISO lossless replacement + adding new PIC1.PNG
    let iso_src = dir.join("psp_orig.iso");
    let iso_dst = dir.join("psp_new.iso");
    fs::write(&iso_src, build_synthetic_iso("psp")).unwrap();
    let new_icon = b"\x89PNG\r\n\x1a\nNEW_ICON_BYTES_123";
    let new_bg = b"\x89PNG\r\n\x1a\nNEW_PIC1_BYTES_456";
    save_game_artwork(&iso_src, &iso_dst, Some(new_icon), Some(new_bg), |_| {}).unwrap();
    let art_iso = open_game_artwork(&iso_dst).unwrap();
    assert_eq!(art_iso.title.as_deref(), Some("Test PSP Game"));
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    assert_eq!(b64.decode(art_iso.icon_base64.unwrap()).unwrap(), new_icon);
    assert_eq!(b64.decode(art_iso.background_base64.unwrap()).unwrap(), new_bg);

    // Test PBP lossless replacement preserving DATA.PSP & DATA.PSAR
    let pbp_src = dir.join("orig.pbp");
    let pbp_dst = dir.join("new.pbp");
    fs::write(&pbp_src, build_synthetic_pbp(b"NPUMDIMG_KEEP_ME", b"OLD_ICON", b"OLD_BG")).unwrap();
    save_game_artwork(&pbp_src, &pbp_dst, Some(new_icon), Some(new_bg), |_| {}).unwrap();
    let art_pbp = open_game_artwork(&pbp_dst).unwrap();
    assert_eq!(b64.decode(art_pbp.icon_base64.unwrap()).unwrap(), new_icon);
    assert_eq!(b64.decode(art_pbp.background_base64.unwrap()).unwrap(), new_bg);
    let raw_pbp = fs::read(&pbp_dst).unwrap();
    assert!(raw_pbp.windows(16).any(|w| w == b"NPUMDIMG_KEEP_ME"));

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn test_real_cli_chd_cso_zso_patch_roundtrip() {
    let tools_dir = ensure_embedded_tools().expect("embedded tools must extract");
    let chdman = tools_dir.join("chdman.exe");
    let rc = tools_dir.join("rom-converto.exe");
    if !chdman.is_file() || !rc.is_file() {
        panic!("Missing extracted tools in {}", tools_dir.display());
    }

    let dir = make_temp_dir("e2e");
    let ps_temp = dir.join(".ps_temp").join("job_abc");
    fs::create_dir_all(&ps_temp).unwrap();

    // Create a 128-sector (256 KB) valid PSP ISO for real CLI tests
    let mut iso_bytes = build_synthetic_iso("psp");
    iso_bytes.resize(128 * 2048, 0);
    // Update PVD volume sector count
    iso_bytes[16 * 2048 + 80..16 * 2048 + 84].copy_from_slice(&128u32.to_le_bytes());
    iso_bytes[16 * 2048 + 84..16 * 2048 + 88].copy_from_slice(&128u32.to_be_bytes());
    let iso_in = dir.join("psp_test.iso");
    fs::write(&iso_in, &iso_bytes).unwrap();

    // 1. CHD createdvd -hs 2048 -> verify -> extractdvd
    let chd_out = dir.join("psp_test.chd");
    let st = Command::new(&chdman)
        .args(["createdvd", "-hs", "2048", "-i"])
        .arg(&iso_in)
        .args(["-o"])
        .arg(&chd_out)
        .arg("-f")
        .status()
        .unwrap();
    assert!(st.success(), "chdman createdvd failed");
    assert!(Command::new(&chdman).args(["verify", "-i"]).arg(&chd_out).status().unwrap().success());

    let iso_from_chd = dir.join("psp_from_chd.iso");
    assert!(Command::new(&chdman)
        .args(["extractdvd", "-i"])
        .arg(&chd_out)
        .args(["-o"])
        .arg(&iso_from_chd)
        .arg("-f")
        .status()
        .unwrap()
        .success());
    assert_eq!(fs::read(&iso_from_chd).unwrap(), iso_bytes);

    // 2. CSO / ZSO compress -> verify --full -> decompress
    for fmt in ["cso", "zso"] {
        let out_c = dir.join(format!("psp_test.{fmt}"));
        let out_i = dir.join(format!("psp_from_{fmt}.iso"));
        assert!(Command::new(&rc)
            .args(["cso", "compress", "--no-update-check", "--format", fmt, "-f"])
            .arg(&iso_in)
            .arg(&out_c)
            .status()
            .unwrap()
            .success());
        assert!(Command::new(&rc)
            .args(["cso", "verify", "--no-update-check", "--full"])
            .arg(&out_c)
            .status()
            .unwrap()
            .success());
        let p = probe_single_file(&out_c);
        assert_eq!(p.platform, Platform::Psp);
        assert_eq!(p.disc_id.as_deref(), Some("ULJM-05800"));

        assert!(Command::new(&rc)
            .args(["cso", "decompress", "--no-update-check", "-f"])
            .arg(&out_c)
            .arg(&out_i)
            .status()
            .unwrap()
            .success());
        assert_eq!(fs::read(&out_i).unwrap(), iso_bytes);
    }

    // 3. Patch apply (IPS patch changing 4 bytes at offset 0x10)
    let rom = dir.join("orig.bin");
    let orig_data = vec![0xAAu8; 64];
    fs::write(&rom, &orig_data).unwrap();
    let patch = dir.join("fix.ips");
    let mut ips = b"PATCH".to_vec();
    ips.extend_from_slice(&[0x00, 0x00, 0x10]); // offset 16
    ips.extend_from_slice(&[0x00, 0x04]); // size 4
    ips.extend_from_slice(b"TEST");
    ips.extend_from_slice(b"EOF");
    fs::write(&patch, &ips).unwrap();
    let patched = dir.join("patched.bin");
    assert!(Command::new(&rc)
        .args(["patch", "apply", "--no-update-check", "-f"])
        .arg(&rom)
        .arg(&patch)
        .arg(&patched)
        .status()
        .unwrap()
        .success());
    let patched_bytes = fs::read(&patched).unwrap();
    assert_eq!(&patched_bytes[0x10..0x14], b"TEST");
    assert_eq!(fs::read(&rom).unwrap(), orig_data, "original ROM must stay untouched");

    // 4. Temp cleanup removes both job dir and empty .ps_temp parent
    let ps_temp_parent = ps_temp.parent().unwrap().to_path_buf();
    cleanup_job_temp_with_retry(&ps_temp);
    assert!(!ps_temp.exists());
    assert!(!ps_temp_parent.exists());

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn test_chinese_paths_high_lba_chd_probe_and_ps2cd_iso_pipeline() {
    use crate::core::disc_formats::alias_or_copy_ascii;
    use crate::core::disc_probe::probe_chd_with_rom_converto;
    let tools_dir = ensure_embedded_tools().expect("embedded tools must extract");
    let chdman = tools_dir.join("chdman.exe");
    let rc = tools_dir.join("rom-converto.exe");

    let dir = make_temp_dir("regress").join("中文目录_测试");
    let work = dir.join("work");
    let out = dir.join("out");
    fs::create_dir_all(&work).unwrap();
    fs::create_dir_all(&out).unwrap();

    // A. Build high-LBA PSP ISO (PARAM.SFO at LBA 200, well past 256KB!)
    let mut psp_high = vec![0u8; 256 * 2048];
    let pvd = 16 * 2048;
    psp_high[pvd] = 1;
    psp_high[pvd + 1..pvd + 6].copy_from_slice(b"CD001");
    psp_high[pvd + 6] = 1;
    psp_high[pvd + 80..pvd + 84].copy_from_slice(&256u32.to_le_bytes());
    psp_high[pvd + 84..pvd + 88].copy_from_slice(&256u32.to_be_bytes());
    psp_high[pvd + 128..pvd + 130].copy_from_slice(&2048u16.to_le_bytes());
    psp_high[pvd + 130..pvd + 132].copy_from_slice(&2048u16.to_be_bytes());
    let rr = dir_record("\0", 18, 2048, true);
    psp_high[pvd + 156..pvd + 156 + rr.len()].copy_from_slice(&rr);
    psp_high[17 * 2048] = 255;
    psp_high[17 * 2048 + 1..17 * 2048 + 6].copy_from_slice(b"CD001");
    psp_high[17 * 2048 + 6] = 1;
    let mut root = dir_record("\0", 18, 2048, true);
    root.extend(dir_record("\x01", 18, 2048, true));
    root.extend(dir_record("PSP_GAME", 180, 2048, true));
    psp_high[18 * 2048..18 * 2048 + root.len()].copy_from_slice(&root);
    let sfo = build_param_sfo("High LBA PSP", "ULJM-99999");
    let mut sub = dir_record("\0", 180, 2048, true);
    sub.extend(dir_record("\x01", 18, 2048, true));
    sub.extend(dir_record("PARAM.SFO;1", 200, sfo.len() as u32, false));
    psp_high[180 * 2048..180 * 2048 + sub.len()].copy_from_slice(&sub);
    psp_high[200 * 2048..200 * 2048 + sfo.len()].copy_from_slice(&sfo);

    let iso_cn = dir.join("高扇区游戏.iso");
    fs::write(&iso_cn, &psp_high).unwrap();
    alias_or_copy_ascii(&iso_cn, &work.join("in.iso")).unwrap();

    // Compress & verify using relative paths under Chinese cwd
    assert!(Command::new(&chdman)
        .current_dir(&dir)
        .args(["createdvd", "-hs", "2048", "-i", "work/in.iso", "-o", "out/out.chd", "-f"])
        .status()
        .unwrap()
        .success());
    assert!(Command::new(&chdman)
        .current_dir(&dir)
        .args(["verify", "-i", "out/out.chd"])
        .status()
        .unwrap()
        .success());

    let chd_cn = dir.join("中文高扇区.chd");
    fs::rename(out.join("out.chd"), &chd_cn).unwrap();
    let (is_dvd, _tracks, _m2f2, res) = probe_chd_with_rom_converto(&chd_cn).unwrap();
    assert!(is_dvd);
    let info = res.expect("high-LBA PARAM.SFO must be probed via rom-converto info");
    assert_eq!(info.platform, Platform::Psp);
    assert_eq!(info.title.as_deref(), Some("High LBA PSP"));
    assert_eq!(info.disc_id.as_deref(), Some("ULJM-99999"));

    // B. PS2 CD CHD -> two-step safe ISO pipeline (extractcd -> cue to-iso)
    let ps2_iso = build_synthetic_iso("ps2_cd");
    let mut raw_cd = Vec::with_capacity(32 * 2352);
    for i in 0..32 {
        let mut sec = [0u8; 2352];
        sec[0..12].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
        sec[15] = 1; // MODE1/2352
        sec[16..16 + 2048].copy_from_slice(&ps2_iso[i * 2048..(i + 1) * 2048]);
        raw_cd.extend_from_slice(&sec);
    }
    fs::write(work.join("ps2cd.bin"), &raw_cd).unwrap();
    fs::write(
        work.join("ps2cd.cue"),
        "FILE \"ps2cd.bin\" BINARY\r\n  TRACK 01 MODE1/2352\r\n    INDEX 01 00:00:00\r\n",
    )
    .unwrap();
    assert!(Command::new(&chdman)
        .current_dir(&dir)
        .args(["createcd", "-i", "work/ps2cd.cue", "-o", "out/ps2cd.chd", "-f"])
        .status()
        .unwrap()
        .success());
    assert!(Command::new(&chdman)
        .current_dir(&dir)
        .args(["extractcd", "-i", "out/ps2cd.chd", "-o", "work/ps2cd_ext.cue", "-f"])
        .status()
        .unwrap()
        .success());
    let ps2_iso_out = out.join("ps2cd_pure.iso");
    assert!(Command::new(&rc)
        .args(["cue", "to-iso", "--no-update-check", "-f"])
        .arg(work.join("ps2cd_ext.cue"))
        .arg(&ps2_iso_out)
        .status()
        .unwrap()
        .success());
    let got_iso = fs::read(&ps2_iso_out).unwrap();
    assert_eq!(got_iso.len() % 2048, 0);
    assert_eq!(&got_iso[16 * 2048 + 1..16 * 2048 + 6], b"CD001");

    fs::remove_dir_all(dir.parent().unwrap()).ok();
}

#[test]
fn test_regroup_discs_incremental() {
    let dir = make_temp_dir("regroup");
    let iso = build_synthetic_iso("ps1");
    let p1 = dir.join("MetalGear (Disc 1).iso");
    let p2 = dir.join("MetalGear (Disc 2).iso");
    fs::write(&p1, &iso).unwrap();
    fs::write(&p2, &iso).unwrap();
    let d1 = probe_single_file(&p1);
    let d2 = probe_single_file(&p2);
    assert!(d1.disc_group_id.is_none());
    assert!(d2.disc_group_id.is_none());

    let mut both = vec![d1, d2];
    detect_disc_groups(&mut both);
    assert!(both[0].disc_group_id.is_some());
    assert_eq!(both[0].disc_group_id, both[1].disc_group_id);
    assert_eq!(both[0].disc_number, Some(1));
    assert_eq!(both[1].disc_number, Some(2));
    assert_eq!(both[0].disc_total, Some(2));

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn test_unpack_pspk_zst_and_image_data_url() {
    use crate::core::runtime::{unpack_pspk_zst, EMBEDDED_TOOLS_PAK};
    if let Some(pak) = EMBEDDED_TOOLS_PAK {
        let entries = unpack_pspk_zst(pak).expect("tools.pspak.zst must unpack cleanly");
        assert!(entries.iter().any(|(n, b)| n == "chdman.exe" && b.len() > 1_000_000));
        assert!(entries.iter().any(|(n, b)| n == "rom-converto.exe" && b.len() > 10_000_000));
        assert!(entries.iter().any(|(n, b)| n == "makeps3iso.exe" && b.len() > 20_000));
    }
}

#[test]
fn test_ps3_jb_folder_probe_scan_and_makeps3iso_conversion() {
    use crate::core::cli_commands::build_makeps3iso_cmd;
    use crate::core::disc_formats::{create_dir_junction_ascii, remove_dir_junction_safe};
    use crate::core::disc_probe::scan_supported_files;

    let tools_dir = ensure_embedded_tools().expect("embedded tools must extract");
    let makeps3iso = tools_dir.join("makeps3iso.exe");
    assert!(makeps3iso.is_file(), "makeps3iso.exe must be extracted");

    let root = make_temp_dir("ps3_jb");
    let library = root.join("中文游戏库");
    let jb_dir = library.join("测试PS3游戏 [BLUS-30001]");
    let usrdir = jb_dir.join("PS3_GAME").join("USRDIR");
    fs::create_dir_all(&usrdir).unwrap();

    // Minimal valid PS3_DISC.SFB
    let mut sfb = vec![0u8; 0x400];
    sfb[0..4].copy_from_slice(b".SFB");
    sfb[0x04..0x08].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    sfb[0x20..0x2B].copy_from_slice(b"HYBRID_FLAG");
    sfb[0x30..0x34].copy_from_slice(&0x200u32.to_be_bytes());
    sfb[0x34..0x38].copy_from_slice(&0x20u32.to_be_bytes());
    sfb[0x40..0x48].copy_from_slice(b"TITLE_ID");
    sfb[0x50..0x54].copy_from_slice(&0x220u32.to_be_bytes());
    sfb[0x54..0x58].copy_from_slice(&0x10u32.to_be_bytes());
    sfb[0x200] = b'g';
    sfb[0x220..0x22A].copy_from_slice(b"BLUS-30001");
    fs::write(jb_dir.join("PS3_DISC.SFB"), &sfb).unwrap();

    // Build a real PS3 PARAM.SFO using `TITLE_ID` (PSP uses `DISC_ID`, which makeps3iso rejects)
    let build_ps3_param_sfo = |title: &str, title_id: &str| -> Vec<u8> {
        let entries = [("TITLE", title), ("TITLE_ID", title_id)];
        let mut keys = Vec::new();
        let mut data = Vec::new();
        let mut idx = Vec::new();
        for (k, v) in entries {
            let k_off = keys.len() as u16;
            keys.extend_from_slice(k.as_bytes());
            keys.push(0);
            let d_off = data.len() as u32;
            let vb = v.as_bytes();
            data.extend_from_slice(vb);
            data.push(0);
            let pad = (4 - (data.len() % 4)) % 4;
            data.resize(data.len() + pad, 0);
            let d_len = (vb.len() + 1) as u32;
            let max_len = d_len + pad as u32;
            idx.push((k_off, d_len, max_len, d_off));
        }
        let k_pad = (4 - (keys.len() % 4)) % 4;
        keys.resize(keys.len() + k_pad, 0);
        let key_table_start = (20 + idx.len() * 16) as u32;
        let data_table_start = key_table_start + keys.len() as u32;
        let mut out = Vec::new();
        out.extend_from_slice(b"\0PSF");
        out.extend_from_slice(&0x0000_0101u32.to_le_bytes());
        out.extend_from_slice(&key_table_start.to_le_bytes());
        out.extend_from_slice(&data_table_start.to_le_bytes());
        out.extend_from_slice(&(idx.len() as u32).to_le_bytes());
        for (k_off, d_len, max_len, d_off) in idx {
            out.extend_from_slice(&k_off.to_le_bytes());
            out.extend_from_slice(&0x0204u16.to_le_bytes());
            out.extend_from_slice(&d_len.to_le_bytes());
            out.extend_from_slice(&max_len.to_le_bytes());
            out.extend_from_slice(&d_off.to_le_bytes());
        }
        out.extend_from_slice(&keys);
        out.extend_from_slice(&data);
        out
    };
    let sfo = build_ps3_param_sfo("Synthetic PS3 JB", "BLUS-30001");
    fs::write(jb_dir.join("PS3_GAME").join("PARAM.SFO"), &sfo).unwrap();
    let eboot = vec![0x53u8; 8192];
    fs::write(usrdir.join("EBOOT.BIN"), &eboot).unwrap();
    // Distractor files inside the JB folder that MUST NOT be scanned individually
    fs::write(usrdir.join("data.bin"), vec![0x11u8; 4096]).unwrap();
    fs::write(usrdir.join("movie.img"), vec![0x22u8; 2048]).unwrap();

    let expected_size = (sfb.len() + sfo.len() + eboot.len() + 4096 + 2048) as u64;

    // 1. Scanning either the JB folder itself or its parent library returns exactly the JB folder
    assert_eq!(scan_supported_files(&jb_dir), vec![jb_dir.clone()]);
    assert_eq!(scan_supported_files(&library), vec![jb_dir.clone()]);

    // 2. Probing identifies Ps3 / Ps3Folder with metadata and ONLY ps3_decrypt_iso target
    let info = probe_single_file(&jb_dir);
    assert!(info.error.is_none(), "unexpected error: {:?}", info.error);
    assert_eq!(info.platform, Platform::Ps3);
    assert_eq!(info.format, ContainerFormat::Ps3Folder);
    assert!(!info.is_encrypted);
    assert_eq!(info.title.as_deref(), Some("Synthetic PS3 JB"));
    assert_eq!(info.disc_id.as_deref(), Some("BLUS-30001"));
    assert_eq!(info.size_bytes, expected_size);
    assert_eq!(info.available_targets, vec!["ps3_decrypt_iso".to_string()]);
    assert_eq!(info.recommended_target.as_deref(), Some("ps3_decrypt_iso"));

    // 3. Build ISO using ASCII junction inside .ps_temp (matching job_runner pipeline)
    let ps_temp = root.join(".ps_temp");
    let job_temp = ps_temp.join("job_test_ps3");
    let work_dir = job_temp.join("work");
    let stage_out = job_temp.join("out");
    fs::create_dir_all(&work_dir).unwrap();
    fs::create_dir_all(&stage_out).unwrap();
    let junction = work_dir.join("ps3_src");
    create_dir_junction_ascii(&jb_dir, &junction).expect("junction creation must succeed");

    let cmd_spec = build_makeps3iso_cmd(
        Path::new("work/ps3_src"),
        Path::new("out/output.iso"),
        Some(job_temp.clone()),
    );
    let status = Command::new(&makeps3iso)
        .current_dir(cmd_spec.cwd.as_ref().unwrap())
        .stdin(std::process::Stdio::null())
        .args(&cmd_spec.args)
        .output()
        .expect("makeps3iso must spawn");
    eprintln!(
        "makeps3iso status={:?} stdout={} stderr={}",
        status.status,
        String::from_utf8_lossy(&status.stdout),
        String::from_utf8_lossy(&status.stderr)
    );
    assert!(status.status.success(), "makeps3iso must exit 0");

    remove_dir_junction_safe(&junction);
    let out_iso = stage_out.join("output.iso");
    assert!(out_iso.is_file());

    // 4. Probe the generated ISO back: must be plain decrypted PS3 ISO with intact title & disc ID
    let iso_info = probe_single_file(&out_iso);
    assert!(iso_info.error.is_none(), "unexpected ISO probe error: {:?}", iso_info.error);
    assert_eq!(iso_info.platform, Platform::Ps3);
    assert_eq!(iso_info.format, ContainerFormat::Iso);
    assert!(!iso_info.is_encrypted);
    assert_eq!(iso_info.title.as_deref(), Some("Synthetic PS3 JB"));
    assert_eq!(iso_info.disc_id.as_deref(), Some("BLUS-30001"));

    // 5. Cleanup temp & verify original Chinese PS3 JB folder is 100% untouched
    cleanup_job_temp_with_retry(&job_temp);
    assert!(!job_temp.exists());
    assert!(!ps_temp.exists());
    assert!(jb_dir.join("PS3_DISC.SFB").is_file());
    assert!(jb_dir.join("PS3_GAME").join("PARAM.SFO").is_file());
    assert!(usrdir.join("EBOOT.BIN").is_file());
    assert!(usrdir.join("data.bin").is_file());

    fs::remove_dir_all(&root).ok();
}

#[test]
fn test_content_first_probe_ps2_chd_ps3_chd_zso_pregap_cue_and_multidisc_pgd() {
    let tools_dir = ensure_embedded_tools().expect("embedded tools must extract");
    let chdman = tools_dir.join("chdman.exe");
    let rc = tools_dir.join("rom-converto.exe");
    let dir = make_temp_dir("content_first");

    let build_cnf_iso = |cnf: &[u8], total_sectors: usize, cnf_lba: u32, pvd_lba: usize| -> Vec<u8> {
        let mut iso = vec![0u8; total_sectors * 2048];
        if pvd_lba > 16 {
            // Non-primary descriptor at LBA 16 (e.g. boot record type 0)
            iso[16 * 2048] = 0;
            iso[16 * 2048 + 1..16 * 2048 + 6].copy_from_slice(b"CD001");
        }
        let pvd = &mut iso[pvd_lba * 2048..(pvd_lba + 1) * 2048];
        pvd[0] = 1;
        pvd[1..6].copy_from_slice(b"CD001");
        pvd[6] = 1;
        pvd[80..84].copy_from_slice(&(total_sectors as u32).to_le_bytes());
        pvd[84..88].copy_from_slice(&(total_sectors as u32).to_be_bytes());
        pvd[128..130].copy_from_slice(&2048u16.to_le_bytes());
        pvd[130..132].copy_from_slice(&2048u16.to_be_bytes());
        let rr = dir_record("\0", 18, 2048, true);
        pvd[156..156 + rr.len()].copy_from_slice(&rr);
        iso[(pvd_lba + 1) * 2048] = 255;
        iso[(pvd_lba + 1) * 2048 + 1..(pvd_lba + 1) * 2048 + 6].copy_from_slice(b"CD001");
        let mut root = dir_record("\0", 18, 2048, true);
        root.extend(dir_record("\x01", 18, 2048, true));
        root.extend(dir_record("SYSTEM.CNF;1", cnf_lba, cnf.len() as u32, false));
        iso[18 * 2048..18 * 2048 + root.len()].copy_from_slice(&root);
        iso[cnf_lba as usize * 2048..cnf_lba as usize * 2048 + cnf.len()].copy_from_slice(cnf);
        iso
    };

    // 1. PS2 DVD CHD (exact user scenario: SLUS-20652 Splinter Cell!) MUST be Ps2Dvd, NOT Ps1!
    let ps2_dvd_iso = dir.join("ps2_sc.iso");
    fs::write(
        &ps2_dvd_iso,
        build_cnf_iso(b"BOOT2 = cdrom0:\\SLUS_206.52;1\r\nVER = 1.00\r\nVMODE = NTSC\r\n", 64, 20, 16),
    )
    .unwrap();
    let ps2_dvd_chd = dir.join("ps2_sc.chd");
    assert!(Command::new(&chdman)
        .current_dir(&dir)
        .args(["createdvd", "-c", "zlib", "-i", "ps2_sc.iso", "-o", "ps2_sc.chd", "-f"])
        .status()
        .unwrap()
        .success());
    let p_ps2_dvd = probe_single_file(&ps2_dvd_chd);
    assert_eq!(p_ps2_dvd.platform, Platform::Ps2Dvd, "PS2 DVD CHD must NEVER be misidentified as PS1!");
    assert_eq!(p_ps2_dvd.disc_id.as_deref(), Some("SLUS-20652"));
    assert!(p_ps2_dvd.available_targets.contains(&"zso".to_string()));
    assert!(!p_ps2_dvd.available_targets.contains(&"pbp".to_string()));

    // 2. PS2 CD CHD (MODE1/2352) MUST be Ps2Cd
    let ps2_cd_iso_bytes = build_cnf_iso(b"BOOT2 = cdrom0:\\SLUS_203.12;1\r\nVER = 1.00\r\n", 64, 20, 16);
    let mut ps2_cd_raw = Vec::with_capacity(64 * 2352);
    for i in 0..64 {
        let mut s = [0u8; 2352];
        s[0..12].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
        s[15] = 1;
        s[16..16 + 2048].copy_from_slice(&ps2_cd_iso_bytes[i * 2048..(i + 1) * 2048]);
        ps2_cd_raw.extend_from_slice(&s);
    }
    fs::write(dir.join("ps2cd.bin"), &ps2_cd_raw).unwrap();
    fs::write(dir.join("ps2cd.cue"), "FILE \"ps2cd.bin\" BINARY\r\n  TRACK 01 MODE1/2352\r\n    INDEX 01 00:00:00\r\n").unwrap();
    assert!(Command::new(&chdman)
        .current_dir(&dir)
        .args(["createcd", "-i", "ps2cd.cue", "-o", "ps2cd.chd", "-f"])
        .status()
        .unwrap()
        .success());
    let p_ps2_cd = probe_single_file(&dir.join("ps2cd.chd"));
    assert_eq!(p_ps2_cd.platform, Platform::Ps2Cd);
    assert_eq!(p_ps2_cd.disc_id.as_deref(), Some("SLUS-20312"));

    // 3. PS1 CD CHD (MODE2/2352) MUST be Ps1
    let ps1_iso_bytes = build_cnf_iso(b"BOOT = cdrom:\\SLUS_005.51;1\r\nTCB = 4\r\n", 64, 20, 16);
    let mut ps1_raw = Vec::with_capacity(64 * 2352);
    for i in 0..64 {
        let mut s = [0u8; 2352];
        s[0..12].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
        s[15] = 2;
        s[24..24 + 2048].copy_from_slice(&ps1_iso_bytes[i * 2048..(i + 1) * 2048]);
        ps1_raw.extend_from_slice(&s);
    }
    fs::write(dir.join("ps1cd.bin"), &ps1_raw).unwrap();
    fs::write(dir.join("ps1cd.cue"), "FILE \"ps1cd.bin\" BINARY\r\n  TRACK 01 MODE2/2352\r\n    INDEX 01 00:00:00\r\n").unwrap();
    assert!(Command::new(&chdman)
        .current_dir(&dir)
        .args(["createcd", "-i", "ps1cd.cue", "-o", "ps1cd.chd", "-f"])
        .status()
        .unwrap()
        .success());
    let p_ps1_cd = probe_single_file(&dir.join("ps1cd.chd"));
    assert_eq!(p_ps1_cd.platform, Platform::Ps1);
    assert_eq!(p_ps1_cd.disc_id.as_deref(), Some("SLUS-00551"));

    // 4. PS3 CHD (`rom-converto info` yields `content: null` -> fallback 64-sector window MUST find PS3!)
    let mut ps3_iso = vec![0u8; 64 * 2048];
    let pvd = 16 * 2048;
    ps3_iso[pvd] = 1;
    ps3_iso[pvd + 1..pvd + 6].copy_from_slice(b"CD001");
    ps3_iso[pvd + 6] = 1;
    ps3_iso[pvd + 80..pvd + 84].copy_from_slice(&64u32.to_le_bytes());
    ps3_iso[pvd + 84..pvd + 88].copy_from_slice(&64u32.to_be_bytes());
    ps3_iso[pvd + 128..pvd + 130].copy_from_slice(&2048u16.to_le_bytes());
    let rr = dir_record("\0", 18, 2048, true);
    ps3_iso[pvd + 156..pvd + 156 + rr.len()].copy_from_slice(&rr);
    ps3_iso[17 * 2048] = 255;
    ps3_iso[17 * 2048 + 1..17 * 2048 + 6].copy_from_slice(b"CD001");
    let sfb = b"TITLE_ID=BLUS-30001\0";
    let mut root3 = dir_record("\0", 18, 2048, true);
    root3.extend(dir_record("\x01", 18, 2048, true));
    root3.extend(dir_record("PS3_DISC.SFB;1", 20, sfb.len() as u32, false));
    ps3_iso[18 * 2048..18 * 2048 + root3.len()].copy_from_slice(&root3);
    ps3_iso[20 * 2048..20 * 2048 + sfb.len()].copy_from_slice(sfb);
    fs::write(dir.join("ps3.iso"), &ps3_iso).unwrap();
    assert!(Command::new(&rc)
        .args(["chd", "compress", "--no-update-check", "-f"])
        .arg(dir.join("ps3.iso"))
        .arg(dir.join("ps3.chd"))
        .status()
        .unwrap()
        .success());
    let p_ps3_chd = probe_single_file(&dir.join("ps3.chd"));
    assert_eq!(p_ps3_chd.platform, Platform::Ps3);
    assert_eq!(p_ps3_chd.disc_id.as_deref(), Some("BLUS-30001"));

    // 5. High-LBA PS2 DVD ZSO (SYSTEM.CNF at LBA 90)
    let ps2_high = dir.join("ps2_high.iso");
    fs::write(
        &ps2_high,
        build_cnf_iso(b"BOOT2 = cdrom0:\\SLUS_206.52;1\r\nVER = 1.00\r\n", 128, 90, 16),
    )
    .unwrap();
    let ps2_high_zso = dir.join("ps2_high.zso");
    assert!(Command::new(&rc)
        .args(["cso", "compress", "--no-update-check", "--format", "zso", "-f"])
        .arg(&ps2_high)
        .arg(&ps2_high_zso)
        .status()
        .unwrap()
        .success());
    let p_zso = probe_single_file(&ps2_high_zso);
    assert_eq!(p_zso.platform, Platform::Ps2Dvd);
    assert_eq!(p_zso.disc_id.as_deref(), Some("SLUS-20652"));

    // 6. CUE with 2-second pregap (`INDEX 01 00:02:00` = 150 sectors offset)
    let mut pregap_bin = vec![0u8; 150 * 2352];
    pregap_bin.extend_from_slice(&ps1_raw);
    fs::write(dir.join("pregap.bin"), &pregap_bin).unwrap();
    fs::write(
        dir.join("pregap.cue"),
        "FILE \"pregap.bin\" BINARY\r\n  TRACK 01 MODE2/2352\r\n    INDEX 00 00:00:00\r\n    INDEX 01 00:02:00\r\n",
    )
    .unwrap();
    let p_pregap = probe_single_file(&dir.join("pregap.cue"));
    assert_eq!(p_pregap.platform, Platform::Ps1);
    assert_eq!(p_pregap.disc_id.as_deref(), Some("SLUS-00551"));

    // 7. ISO with PVD at LBA 17
    let pvd17 = dir.join("pvd17.iso");
    fs::write(&pvd17, build_cnf_iso(b"BOOT = cdrom:\\SLPS_012.34;1\r\n", 48, 20, 17)).unwrap();
    let p_pvd17 = probe_single_file(&pvd17);
    assert_eq!(p_pvd17.platform, Platform::Ps1);
    assert_eq!(p_pvd17.disc_id.as_deref(), Some("SLPS-01234"));

    // 8. Multi-disc encrypted PS1 PBP (`PSTITLEIMG` + `\0PGD` at `psar + 0x200`)
    let mut psar = vec![0u8; 0x300];
    psar[0..10].copy_from_slice(b"PSTITLEIMG");
    psar[0x200..0x204].copy_from_slice(b"\0PGD");
    let enc_multi = dir.join("enc_multi.pbp");
    fs::write(&enc_multi, build_synthetic_pbp(&psar, b"I", b"B")).unwrap();
    let p_enc_multi = probe_single_file(&enc_multi);
    assert_eq!(p_enc_multi.format, ContainerFormat::PbpPs1);
    assert_eq!(p_enc_multi.platform, Platform::Ps1);
    assert!(p_enc_multi.is_encrypted);

    fs::remove_dir_all(&dir).ok();
}

#[allow(dead_code)]
fn _unused(_p: &Path) {}
