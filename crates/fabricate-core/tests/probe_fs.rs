use std::path::Path;

use fabricate_core::probe::{
    fs_for_path, fs_type_of, parse_mount_output, parse_mountinfo, FsType, Mount,
};

const MOUNTINFO: &str = "\
22 28 0:21 / /sys rw,nosuid,nodev,noexec,relatime shared:7 - sysfs sysfs rw
28 1 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw,errors=remount-ro
40 28 0:35 / /mnt/data rw,relatime shared:20 - btrfs /dev/sdb1 rw,space_cache=v2
41 28 8:17 / /srv/big\\040disk rw,relatime shared:21 - xfs /dev/sdb1 rw,attr2,inode64
42 28 0:40 / /var/lib/docker/overlay2/x/merged rw,relatime - overlay overlay rw,lowerdir=/a
43 40 0:36 / /mnt/data/snap rw,relatime shared:22 - ext4 /dev/sdc1 rw
";

const MOUNT_OUT: &str = "\
/dev/disk3s1s1 on / (apfs, sealed, local, read-only, journaled)
devfs on /dev (devfs, local, nobrowse)
/dev/disk3s5 on /System/Volumes/Data (apfs, local, journaled, protect, root data)
/dev/disk4s1 on /Volumes/My Backup (hfs, local, nodev, nosuid, journaled)
map auto_home on /System/Volumes/Data/home (autofs, automounted, nobrowse)
";

#[test]
fn parses_linux_mountinfo_including_escaped_spaces() {
    let mounts = parse_mountinfo(MOUNTINFO);
    assert_eq!(mounts.len(), 6);
    assert_eq!(
        mounts[3],
        Mount {
            mount_point: "/srv/big disk".into(),
            fstype: "xfs".into()
        }
    );
    assert_eq!(mounts[2].fstype, "btrfs");
}

#[test]
fn parses_macos_mount_output() {
    let mounts = parse_mount_output(MOUNT_OUT);
    assert_eq!(mounts.len(), 5);
    assert_eq!(
        mounts[0],
        Mount {
            mount_point: "/".into(),
            fstype: "apfs".into()
        }
    );
    assert_eq!(
        mounts[3],
        Mount {
            mount_point: "/Volumes/My Backup".into(),
            fstype: "hfs".into()
        }
    );
}

#[test]
fn garbage_lines_are_skipped_not_fatal() {
    assert!(parse_mountinfo("not a mountinfo line\n\n").is_empty());
    assert!(parse_mount_output("nonsense\n").is_empty());
}

#[test]
fn maps_fs_names_to_types() {
    assert_eq!(FsType::from_name("apfs"), FsType::Apfs);
    assert_eq!(FsType::from_name("btrfs"), FsType::Btrfs);
    assert_eq!(FsType::from_name("xfs"), FsType::Xfs);
    assert_eq!(FsType::from_name("ext4"), FsType::Ext4);
    assert_eq!(FsType::from_name("zfs"), FsType::Other("zfs".into()));
    assert_eq!(FsType::Xfs.to_string(), "xfs");
    assert_eq!(FsType::Other("zfs".into()).to_string(), "zfs");
}

#[test]
fn apfs_btrfs_and_xfs_are_the_known_copy_on_write_filesystems() {
    assert!(FsType::Apfs.is_known_cow());
    assert!(FsType::Btrfs.is_known_cow());
    assert!(FsType::Xfs.is_known_cow());
    assert!(!FsType::Ext4.is_known_cow());
    assert!(!FsType::Other("overlay".into()).is_known_cow());
}

#[test]
fn the_longest_matching_mount_point_wins() {
    let mounts = parse_mountinfo(MOUNTINFO);
    let at = |p: &str| fs_for_path(&mounts, Path::new(p)).unwrap();
    assert_eq!(at("/home/tom/repo"), FsType::Ext4); // falls to /
    assert_eq!(at("/mnt/data/work/x"), FsType::Btrfs);
    assert_eq!(at("/mnt/data/snap/x"), FsType::Ext4); // nested mount shadows
    assert_eq!(at("/srv/big disk/repo"), FsType::Xfs);
}

#[test]
fn a_mount_point_only_matches_whole_path_components() {
    let mounts = parse_mountinfo(MOUNTINFO);
    // "/mnt/database" shares a string prefix with "/mnt/data" but is not under it.
    assert_eq!(
        fs_for_path(&mounts, Path::new("/mnt/database")),
        Some(FsType::Ext4)
    );
}

#[test]
fn a_later_mount_on_the_same_point_shadows_an_earlier_one() {
    let mounts = vec![
        Mount {
            mount_point: "/w".into(),
            fstype: "ext4".into(),
        },
        Mount {
            mount_point: "/w".into(),
            fstype: "btrfs".into(),
        },
    ];
    assert_eq!(fs_for_path(&mounts, Path::new("/w/x")), Some(FsType::Btrfs));
}

#[test]
fn no_mounts_means_unknown() {
    assert_eq!(fs_for_path(&[], Path::new("/x")), None);
}

#[cfg(target_os = "linux")]
#[test]
fn the_real_probe_finds_a_filesystem_for_a_real_directory() {
    let dir = tempfile::tempdir().unwrap();
    let fs = fs_type_of(dir.path()).expect("linux exposes /proc/self/mountinfo");
    println!("tempdir is on {fs}");
}
