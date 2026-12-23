//! Tells a built-in camera from one that somebody plugged in.
//!
//! A USB device chooses its own name, maker and serial number, so none of them
//! prove anything. The computer's firmware says which of its USB ports lead to
//! built-in parts, and nothing that is plugged in can change that.

use std::path::Path;

/// Whether the video device at `device`, its canonical directory in sysfs, is
/// part of this computer.
///
/// Every port from the computer to the camera must be marked as built in. One is
/// not enough: an internal hub can have a socket on the outside, and a hub that
/// somebody plugged in can say anything about its own ports. A port that the
/// firmware says nothing about does not count as built in.
pub fn is_built_in(device: &Path) -> bool {
    let Some(root_hub) = device.ancestors().filter(|dir| is_root_hub(dir)).last() else {
        return false;
    };
    let mut ports = device
        .ancestors()
        .take_while(|dir| *dir != root_hub)
        .filter(|dir| !is_interface(dir))
        .peekable();
    ports.peek().is_some() && ports.all(is_hardwired)
}

fn is_hardwired(usb_device: &Path) -> bool {
    std::fs::read_to_string(usb_device.join("port/connect_type"))
        .is_ok_and(|connect_type| connect_type.trim() == "hardwired")
}

/// One function of a USB device, such as `1-1:1.2`. It has no port of its own.
fn is_interface(dir: &Path) -> bool {
    dir.file_name().is_some_and(|name| name.to_string_lossy().contains(':'))
}

/// The kernel calls them `usb1`, `usb2` and so on.
fn is_root_hub(dir: &Path) -> bool {
    dir.file_name()
        .and_then(|name| name.to_str()?.strip_prefix("usb"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    /// A copy of the parts of sysfs that matter.
    struct Tree(PathBuf);

    impl Tree {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("authface-trust-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn device(&self, path: &str) -> PathBuf {
            let dir = self.0.join(path);
            fs::create_dir_all(&dir).unwrap();
            dir
        }

        fn port(&self, device: &str, connect_type: &str) {
            let port = self.device(device).join("port");
            fs::create_dir_all(&port).unwrap();
            fs::write(port.join("connect_type"), format!("{connect_type}\n")).unwrap();
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn hardwired_port() {
        let tree = Tree::new("hardwired");
        tree.port("pci0/usb1/1-1", "hardwired");
        assert!(is_built_in(&tree.device("pci0/usb1/1-1/1-1:1.2")));
    }

    #[test]
    fn behind_an_internal_hub() {
        let tree = Tree::new("internal-hub");
        tree.port("pci0/usb1/1-2", "hardwired");
        tree.port("pci0/usb1/1-2/1-2.3", "hardwired");
        assert!(is_built_in(&tree.device("pci0/usb1/1-2/1-2.3/1-2.3:1.0")));
    }

    /// An internal hub can also lead to a socket on the outside.
    #[test]
    fn socket_on_an_internal_hub() {
        for connect_type in ["hotplug", "unknown", "not used", ""] {
            let tree = Tree::new("internal-hub-socket");
            tree.port("pci0/usb1/1-2", "hardwired");
            tree.port("pci0/usb1/1-2/1-2.3", connect_type);
            let camera = tree.device("pci0/usb1/1-2/1-2.3/1-2.3:1.0");
            assert!(!is_built_in(&camera), "{connect_type:?}");
        }
        let tree = Tree::new("internal-hub-silent");
        tree.port("pci0/usb1/1-2", "hardwired");
        assert!(!is_built_in(&tree.device("pci0/usb1/1-2/1-2.3/1-2.3:1.0")));
    }

    #[test]
    fn root_hub_itself() {
        let tree = Tree::new("root-hub");
        assert!(!is_built_in(&tree.device("pci0/usb1/1-0:1.0")));
    }

    #[test]
    fn pluggable_port() {
        let tree = Tree::new("pluggable");
        tree.port("pci0/usb3/3-1", "hotplug");
        assert!(!is_built_in(&tree.device("pci0/usb3/3-1/3-1:1.2")));
    }

    #[test]
    fn external_hub_cannot_vouch() {
        let tree = Tree::new("external-hub");
        tree.port("pci0/usb3/3-1", "hotplug");
        tree.port("pci0/usb3/3-1/3-1.2", "hardwired");
        fs::write(tree.device("pci0/usb3/3-1/3-1.2").join("removable"), "fixed\n").unwrap();
        assert!(!is_built_in(&tree.device("pci0/usb3/3-1/3-1.2/3-1.2:1.0")));
    }

    #[test]
    fn unknown_or_missing() {
        for connect_type in ["unknown", "not used", "", "hardwired?"] {
            let tree = Tree::new("unknown");
            tree.port("pci0/usb1/1-1", connect_type);
            assert!(!is_built_in(&tree.device("pci0/usb1/1-1/1-1:1.2")), "{connect_type:?}");
        }
        let tree = Tree::new("missing");
        assert!(!is_built_in(&tree.device("pci0/usb1/1-1/1-1:1.2")));
        assert!(!is_built_in(Path::new("/")));
        assert!(!is_built_in(Path::new("")));
    }

    #[test]
    fn virtual_camera() {
        let tree = Tree::new("virtual");
        assert!(!is_built_in(&tree.device("virtual/video4linux/video9")));
        // A directory that only looks like a root hub.
        tree.port("usbfake/1-1", "hardwired");
        assert!(!is_built_in(&tree.device("usbfake/1-1/1-1:1.0")));
    }
}
