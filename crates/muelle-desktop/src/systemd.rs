//! Starting a program as a service of the user's systemd: it then belongs to
//! no other program, has limits and a log of its own, and desktops see which
//! application it is.

use std::{
    collections::hash_map::RandomState,
    fmt::Write,
    hash::{BuildHasher, Hasher},
    io::ErrorKind,
};

use futures_lite::StreamExt;
use zbus::{
    Connection, MatchRule, MessageStream,
    message::Type,
    names::OwnedUniqueName,
    zvariant::{OwnedObjectPath, Value},
};

use crate::{
    Environment,
    launch::{Kind, Prepared, Problem, TOKENS},
    portal::{BUS, BUS_PATH, patient},
};

const NAME: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const INTERFACE: &str = "org.freedesktop.systemd1.Manager";
/// systemd's own limit, in bytes.
const LONGEST_UNIT: usize = 255;

/// Why there is no service.
#[derive(Debug)]
pub(crate) enum Failure {
    /// Surely nothing was started, so another way may be tried. The reason is
    /// fit for the log.
    Refused(String),
    /// Started and failed, or perhaps started: not to be tried again.
    Failed(Problem),
}

pub(crate) async fn start(
    connection: &Connection,
    app: &str,
    title: &str,
    prepared: &Prepared,
    environment: &Environment,
    token: Option<&str>,
) -> Result<(), Failure> {
    let refused = |error: zbus::Error| Failure::Refused(reason(&error));
    let unit = unit_name(app, RandomState::new().build_hasher().finish());
    let properties = properties(title, prepared, environment, token)
        .ok_or_else(|| Failure::Refused("a text is not UTF-8".to_owned()))?;
    // By the name that nobody else can have, the bus sends to this systemd
    // alone, does not try to start one, and zbus drops the signals of others.
    let body = (NAME,);
    let owner = connection.call_method(Some(BUS), BUS_PATH, Some(BUS), "GetNameOwner", &body);
    let owner = patient(owner).await.map_err(refused)?;
    let owner: OwnedUniqueName = owner.body().deserialize().map_err(refused)?;
    // Without a subscriber systemd tells of no job.
    let subscribed = connection.call_method(Some(&owner), PATH, Some(INTERFACE), "Subscribe", &());
    match patient(subscribed).await {
        Err(zbus::Error::MethodError(name, ..))
            if name.as_str() == "org.freedesktop.systemd1.AlreadySubscribed" => {}
        result => drop(result.map_err(refused)?),
    }
    let rule = rule(&owner, &unit).map_err(refused)?;
    let ends = MessageStream::for_match_rule(rule, connection, Some(4));
    let mut ends = patient(ends).await.map_err(refused)?;

    let auxiliary: [(&str, Vec<(&str, Value<'_>)>); 0] = [];
    let body = (unit.as_str(), "fail", properties, auxiliary.as_slice());
    let member = "StartTransientUnit";
    let reply = connection.call_method(Some(&owner), PATH, Some(INTERFACE), member, &body);
    let reply = patient(reply).await.map_err(|error| {
        if says_no(&error) {
            return refused(error);
        }
        let kind = match &error {
            zbus::Error::InputOutput(error) if error.kind() != ErrorKind::TimedOut => Kind::BusGone,
            _ => Kind::Unanswered,
        };
        Failure::Failed(Problem::new(kind, error))
    })?;
    let unclear = |error: zbus::Error| Failure::Failed(Problem::new(Kind::Unanswered, error));
    let job: OwnedObjectPath = reply.body().deserialize().map_err(unclear)?;
    let result = patient(async {
        while let Some(message) = ends.next().await {
            let message = message?;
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
        Ok(Some(result)) if result != "done" => {
            let detail = format!("the job of {unit} ended: {result}");
            Err(Failure::Failed(Problem::new(Kind::ServiceFailed, detail)))
        }
        // Without an end it is still busy, such as with a slow disk. systemd
        // took it, so it is not for the dock to say that it failed.
        _ => Ok(()),
    }
}

/// Only this job's end: others must not wake the dock.
fn rule<'a>(owner: &'a OwnedUniqueName, unit: &'a str) -> zbus::Result<MatchRule<'a>> {
    Ok(MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(owner)?
        .path(PATH)?
        .interface(INTERFACE)?
        .member("JobRemoved")?
        .arg(2, unit)?
        .build())
}

/// Only what kind of error it is. The text could name files.
fn reason(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, ..) => name.as_str().to_owned(),
        zbus::Error::InputOutput(error) => error.kind().to_string(),
        _ => "it cannot be asked over D-Bus".to_owned(),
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
        // Otherwise it would be ignored, also in what a terminal runs.
        ("IgnoreSIGPIPE", false.into()),
        ("ExecStartEx", vec![command].into()),
    ];
    let mut unset: Vec<&str> = environment.missing().collect();
    match token {
        Some(token) => variables.extend(TOKENS.map(|name| format!("{name}={token}"))),
        // One that systemd has from the start of the session is long used.
        None => unset.extend(TOKENS),
    }
    properties.push(("UnsetEnvironment", unset.into()));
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
    fn only_the_end_of_the_one_job_is_heard() -> zbus::Result<()> {
        let owner = OwnedUniqueName::try_from(":1.7")?;
        assert_eq!(
            rule(&owner, r"app-a\x2db@1.service")?.to_string(),
            r"type='signal',sender=':1.7',interface='org.freedesktop.systemd1.Manager',member='JobRemoved',path='/org/freedesktop/systemd1',arg2='app-a\x2db@1.service'"
        );
        Ok(())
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
