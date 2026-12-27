pub(crate) const SYSTEMS: &[(&str, &str)] = &[
    ("ubuntu", "Ubuntu"),
    ("debian", "Debian"),
    ("centos", "CentOS"),
    ("rocky", "Rocky Linux"),
    ("almalinux", "AlmaLinux"),
    ("rhel", "Red Hat"),
    ("fedora", "Fedora"),
    ("arch", "Arch Linux"),
    ("alpine", "Alpine Linux"),
    ("suse", "openSUSE"),
    ("kali", "Kali Linux"),
    ("oracle", "Oracle Linux"),
    ("amazon", "Amazon Linux"),
    ("gentoo", "Gentoo"),
    ("manjaro", "Manjaro"),
    ("raspbian", "Raspberry Pi"),
    ("linux", "Linux"),
    ("windows", "Windows"),
    ("macos", "macOS"),
    ("freebsd", "FreeBSD"),
    ("openbsd", "OpenBSD"),
    ("netbsd", "NetBSD"),
    ("bsd", "DragonFly BSD"),
    ("openeuler", "openEuler 欧拉"),
    ("kylin", "银河麒麟 KylinOS"),
    ("uos", "统信 UOS"),
    ("deepin", "deepin 深度"),
    ("anolis", "龙蜥 Anolis OS"),
    ("alinux", "Alibaba Cloud Linux 阿里云"),
    ("tencentos", "TencentOS 腾讯云"),
    ("opencloudos", "OpenCloudOS"),
    ("openkylin", "openKylin 开放麒麟"),
    ("euleros", "EulerOS"),
    ("neokylin", "中标麒麟 NeoKylin"),
    ("nfs", "中科方德 NFS"),
    ("fnos", "飞牛 fnOS"),
    ("dsm", "群晖 DSM"),
    ("qts", "威联通 QTS"),
    ("ugos", "绿联 UGOS"),
    ("tos", "铁威马 TOS"),
];

pub(crate) fn lookup(key: &str) -> Option<(&'static str, &'static str)> {
    SYSTEMS.iter().copied().find(|(id, _)| *id == key)
}

pub(crate) fn category(key: &str) -> usize {
    match key {
        "fnos" | "dsm" | "qts" | "ugos" | "tos" => 3,
        "openeuler" | "kylin" | "uos" | "deepin" | "anolis" | "alinux" | "tencentos"
        | "opencloudos" | "openkylin" | "euleros" | "neokylin" | "nfs" => 2,
        "ubuntu" | "debian" | "centos" | "rocky" | "almalinux" | "rhel" | "linux" | "windows"
        | "macos" => 1,
        _ => 4,
    }
}
