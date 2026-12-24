//! Starting a program as a service of the user's systemd: it then belongs to
//! no other program, has limits and a log of its own, and desktops see which
//! application it is.

use std::{
    collections::hash_map::RandomState,
    fmt::Write,
    hash::{BuildHasher, Hasher},
};

use futures_lite::StreamExt;
use zbus::{
    Connection, MatchRule, MessageStream,
    message::Type,
    proxy::{CacheProperties, MethodFlags, Proxy},
    zvariant::{OwnedObjectPath, Value},
};

use crate::{
    Environment,
    launch::{Prepared, TOKENS},
    portal::patient,
};

const NAME: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const INTERFACE: &str = "org.freedesktop.systemd1.Manager";
/// systemd's own limit, in bytes.
const LONGEST_UNIT: usize = 255;

/// Why there is no service.
#[derive(Debug)]
pub(crate) enum Failure {
    /// Surely nothing was started, so another way may be tried.
    Refused(String),
    /// Started and failed, or perhaps started: not to be tried again.
    Failed(String),
}

pub(crate) async fn start(
    connection: &Connection,
    app: &str,
    title: &str,
    prepared: &Prepared,
    environment: &Environment,
    token: Option<&str>,
) -> Result<(), Failure> {
    let refused = |error: zbus::Error| Failure::Refused(error.to_string());
    let unit = unit_name(app, RandomState::new().build_hasher().finish());
    let properties = properties(title, prepared, environment, token)
        .ok_or_else(|| Failure::Refused("a text is not UTF-8".to_owned()))?;
    let manager: Proxy<'_> = zbus::proxy::Builder::new(connection)
        .destination(NAME)
        .and_then(|builder| builder.path(PATH))
        .and_then(|builder| builder.interface(INTERFACE))
        .map_err(refused)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(refused)?;
    // Without a subscriber systemd tells of no job. Where it does not run,
    // the bus is not to try to start it.
    let flags = MethodFlags::NoAutoStart.into();
    match patient(manager.call_with_flags::<_, _, ()>("Subscribe", flags, &())).await {
        Err(zbus::Error::MethodError(name, ..))
            if name.as_str() == "org.freedesktop.systemd1.AlreadySubscribed" => {}
        result => drop(result.map_err(refused)?),
    }
    // Only this job's end: others must not wake the dock.
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(NAME)
        .and_then(|rule| rule.path(PATH))
        .and_then(|rule| rule.interface(INTERFACE))
        .and_then(|rule| rule.member("JobRemoved"))
        .and_then(|rule| rule.arg(2, unit.as_str()))
        .map_err(refused)?
        .build();
    let ends = MessageStream::for_match_rule(rule, connection, Some(4));
    let mut ends = patient(ends).await.map_err(refused)?;

    let auxiliary: [(&str, Vec<(&str, Value<'_>)>); 0] = [];
    let body = (unit.as_str(), "fail", properties, auxiliary.as_slice());
    let reply = patient(manager.call_method("StartTransientUnit", &body)).await;
    let reply = reply.map_err(|error| {
        if says_no(&error) {
            Failure::Refused(error.to_string())
        } else {
            Failure::Failed(error.to_string())
        }
    })?;
    let job: OwnedObjectPath = match reply.body().deserialize() {
        Ok(job) => job,
        Err(error) => return Err(Failure::Failed(error.to_string())),
    };
    // The bus writes the sender; anybody could send a signal like this one.
    let header = reply.header();
    let result = patient(async {
        while let Some(message) = ends.next().await {
            let message = message?;
            if message.header().sender() != header.sender() {
                continue;
            }
            let body = message.body();
            let (_, ended, _, result): (u32, OwnedObjectPath, String, String) =
                body.deserialize()?;
            if ended == job {
                return Ok(Some(result));
            }
        }
        Ok(None)
    })
    .await;
    match result {
        Ok(Some(result)) if result != "done" => Err(Failure::Failed(format!(
            "the job of {unit} ended: {result}"
        ))),
        // Without an end it is still busy, such as with a slow disk. systemd
        // took it, so it is not for the dock to say that it failed.
        _ => Ok(()),
    }
}

/// Whether systemd, or the bus in its place, has answered that it does not do
/// it. An answer that got lost says nothing.
fn says_no(error: &zbus::Error) -> bool {
    let zbus::Error::MethodError(name, ..) = error else {
        return false;
    };
    !matches!(
        name.as_str(),
        "org.freedesktop.DBus.Error.NoReply"
            | "org.freedesktop.DBus.Error.Timeout"
            | "org.freedesktop.DBus.Error.TimedOut"
            | "org.freedesktop.DBus.Error.Disconnected"
    )
}

/// `None` when something is not UTF-8, which D-Bus cannot carry.
fn properties<'a>(
    title: &'a str,
    prepared: &'a Prepared,
    environment: &'a Environment,
    token: Option<&str>,
) -> Option<Vec<(&'static str, Value<'a>)>> {
    let mut arguments = vec![prepared.name.to_str()?];
    for argument in &prepared.args {
        arguments.push(argument.to_str()?);
    }
    let mut variables = Vec::new();
    for (name, value) in environment.variables() {
        variables.push(format!("{name}={}", value.to_str()?));
    }
    // systemd replaces `$` in arguments unless it is told not to.
    let command = (prepared.program.to_str()?, arguments, vec!["no-env-expand"]);
    let mut properties = vec![
        ("Description", title.into()),
        // The job then ends when the program runs, or cannot.
        ("Type", "exec".into()),
        // Many programs end their first process at once.
        ("ExitType", "cgroup".into()),
        ("Slice", "app.slice".into()),
        ("CollectMode", "inactive-or-failed".into()),
        ("WorkingDirectory", prepared.folder.to_str()?.into()),
        ("ExecStartEx", vec![command].into()),
    ];
    match token {
        Some(token) => variables.extend(TOKENS.map(|name| format!("{name}={token}"))),
        // One that systemd has from the start of the session is long used.
        None => properties.push(("UnsetEnvironment", TOKENS.to_vec().into())),
    }
    properties.push(("Environment", variables.into()));
    Some(properties)
}

/// `app-<launcher>-<application>@<random>.service`, by which desktops find
/// the application (systemd's "Desktop Environment Integration"). `-` and
/// whatever else has a meaning in names is escaped as `systemd-escape` does.
fn unit_name(app: &str, random: u64) -> String {
    let mut unit = "app-muelle-".to_owned();
    let end = format!("@{random:016x}.service");
    for (index, byte) in app.bytes().enumerate() {
        let mut part = String::new();
        let plain = byte.is_ascii_alphanumeric()
            || matches!(byte, b':' | b'_')
            || (byte == b'.' && index > 0);
        if plain {
            part.push(byte.into());
        } else {
            let _ = write!(part, "\\x{byte:02x}");
        }
        if unit.len() + part.len() + end.len() > LONGEST_UNIT {
            break;
        }
        unit.push_str(&part);
    }
    unit + &end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_escaped() {
        let name = |app| unit_name(app, 0x1a);
        let end = "@000000000000001a.service";
        for (app, escaped) in [
            ("org.kde.dolphin", "org.kde.dolphin"),
            ("code-oss", r"code\x2doss"),
            ("Portal 2", r"Portal\x202"),
            ("a@b%c/d\\e", r"a\x40b\x25c\x2fd\x5ce"),
            (".hidden", r"\x2ehidden"),
            ("é", r"\xc3\xa9"),
        ] {
            assert_eq!(name(app), format!("app-muelle-{escaped}{end}"));
        }
    }

    #[test]
    fn long_names_end_between_two_characters() {
        for app in [
            "x".repeat(400),
            "-".repeat(400),
            format!("x{}", "-".repeat(400)),
        ] {
            let name = unit_name(&app, u64::MAX);
            assert!((252..=LONGEST_UNIT).contains(&name.len()), "{name}");
            assert!(name.ends_with("@ffffffffffffffff.service"));
            let middle = name
                .trim_start_matches("app-muelle-")
                .trim_end_matches("@ffffffffffffffff.service");
            assert_eq!(middle.replace(r"\x2d", "").replace('x', ""), "");
        }
    }
}
