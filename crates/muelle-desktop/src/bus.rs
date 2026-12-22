//! Where the user's session bus is, and the way there.

use std::{
    env,
    ffi::OsStr,
    io,
    os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            fs::FileTypeExt,
            net::{SocketAddr, UnixStream},
        },
    },
    path::{Path, PathBuf},
};

use zbus::address::{
    Address,
    transport::{Transport, UnixSocket},
};

/// A message bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bus(Place);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    /// As in the D-Bus specification: one or more, separated by `;`.
    Addresses(String),
    Socket(PathBuf),
}

impl Bus {
    #[must_use]
    pub fn at(addresses: &str) -> Self {
        Self(Place::Addresses(addresses.to_owned()))
    }

    /// The session bus, or `None` when this session has none.
    #[must_use]
    pub fn session() -> Option<Self> {
        Self::find(
            env::var_os("DBUS_SESSION_BUS_ADDRESS").as_deref(),
            env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).as_deref(),
        )
    }

    fn find(addresses: Option<&OsStr>, runtime: Option<&Path>) -> Option<Self> {
        if let Some(addresses) = addresses.filter(|addresses| !addresses.is_empty()) {
            return addresses.to_str().map(Self::at);
        }
        let socket = runtime.filter(|path| path.is_absolute())?.join("bus");
        socket
            .metadata()
            .is_ok_and(|data| data.file_type().is_socket())
            .then_some(Self(Place::Socket(socket)))
    }

    /// Connects on the calling thread. `zbus` would do it on one more, which
    /// then stays and wakes up twice a second. Only Unix sockets, which is
    /// what session buses have.
    pub(crate) fn connect(&self) -> io::Result<UnixStream> {
        let addresses = match &self.0 {
            Place::Socket(path) => return UnixStream::connect(path),
            Place::Addresses(addresses) => addresses,
        };
        let mut result = Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the session bus has no address",
        ));
        for address in addresses.split(';').filter(|address| !address.is_empty()) {
            result = connect(address);
            if result.is_ok() {
                break;
            }
        }
        result
    }
}

fn connect(address: &str) -> io::Result<UnixStream> {
    let parsed: Address = address.parse().map_err(io::Error::other)?;
    let socket = match parsed.transport() {
        Transport::Unix(unix) => match unix.path() {
            UnixSocket::File(path) => SocketAddr::from_pathname(path)?,
            UnixSocket::Abstract(name) => SocketAddr::from_abstract_name(name.as_bytes())?,
            _ => return Err(unsupported(address)),
        },
        _ => return Err(unsupported(address)),
    };
    UnixStream::connect_addr(&socket)
}

fn unsupported(address: &str) -> io::Error {
    let text = format!("a bus at {address} is not supported");
    io::Error::new(io::ErrorKind::Unsupported, text)
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::net::UnixListener};

    use super::*;

    #[test]
    fn the_address_wins_over_the_folder() {
        let find = |address: &str| Bus::find(Some(OsStr::new(address)), None);
        assert_eq!(find("unix:abstract=x"), Some(Bus::at("unix:abstract=x")));
        assert_eq!(find(""), None);
        assert_eq!(Bus::find(None, None), None);
        assert_eq!(Bus::find(None, Some(Path::new("."))), None);
    }

    #[test]
    fn the_folder_counts_only_with_a_socket_in_it() -> io::Result<()> {
        let folder = env::temp_dir().join(format!("muelle bus,{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder)?;
        let find = || Bus::find(Some(OsStr::new("")), Some(&folder));
        assert_eq!(find(), None);
        fs::write(folder.join("bus"), "")?;
        assert_eq!(find(), None);
        fs::remove_file(folder.join("bus"))?;
        let _listener = UnixListener::bind(folder.join("bus"))?;
        let connected = find().map(|bus| bus.connect().is_ok());
        fs::remove_dir_all(&folder)?;
        assert_eq!(connected, Some(true));
        Ok(())
    }

    #[test]
    fn addresses_are_tried_in_turn() -> io::Result<()> {
        let name = format!("muelle-test-{}", std::process::id());
        let _listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name)?)?;
        let connect = |addresses: &str| Bus::at(addresses).connect();
        let good = format!("unix:abstract={name}");
        assert!(connect(&good).is_ok());
        assert!(connect(&format!("unix:path=/nowhere/bus;{good};")).is_ok());
        assert!(connect(&format!("{good};unix:path=/nowhere/bus")).is_ok());
        assert!(connect("unix:path=/nowhere/bus").is_err());
        assert!(connect("tcp:host=localhost,port=1").is_err());
        assert!(connect("unix:tmpdir=/tmp").is_err());
        assert!(connect("nonsense").is_err());
        assert!(connect(";").is_err());
        Ok(())
    }
}
