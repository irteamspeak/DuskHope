//! Pictures of people and groups on a real TeamSpeak server that knows nobody yet. `TS_TEST_KEY` is its privilege key:
//! `TS_TEST_ADDR=127.0.0.1:9987 TS_TEST_KEY=… DUSKHOPE_TS_IDENTITY=/tmp/id.json cargo test -p duskhope-client-core looks_on_teamspeak -- --ignored --nocapture`

use futures::StreamExt;
use tokio::io::AsyncWriteExt;
use tsclientlib::{prelude::*, Connection, DisconnectOptions, Identity, StreamItem};
use tsproto_packets::packets::{Direction, Flags, OutCommand, PacketType};

use super::*;

/// Somebody with another client, which can do what ours can't.
struct Other {
    rt: tokio::runtime::Runtime,
    con: Connection,
}

fn command(name: &'static str, args: &[(&str, &str)]) -> OutCommand {
    let mut cmd = OutCommand::new(Direction::C2S, Flags::empty(), PacketType::Command, name);
    args.iter().for_each(|(k, v)| cmd.write_arg(k, v));
    cmd
}

impl Other {
    fn new(name: &str) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let addr = std::env::var("TS_TEST_ADDR").expect("TS_TEST_ADDR");
        let con = rt.block_on(async { Connection::build(addr).name(name.to_string()).identity(Identity::create()).connect().unwrap() });
        let mut other = Self { rt, con };
        other.until(|i| matches!(i, StreamItem::BookEvents(_)).then_some(()));
        other
    }

    fn until<T>(&mut self, mut pick: impl FnMut(StreamItem) -> Option<T>) -> T {
        let Self { rt, con } = self;
        let found = async {
            loop {
                if let Some(t) = pick(con.events().next().await.expect("connected").expect("no error")) {
                    return t;
                }
            }
        };
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(20), found).await.expect("in time") })
    }

    fn tell(&mut self, cmd: OutCommand) -> Result<(), String> {
        let handle = cmd.send_with_result(&mut self.con).unwrap();
        self.until(|i| match i {
            StreamItem::MessageResult(h, r) if h == handle => Some(r.map_err(|e| e.error.to_string())),
            _ => None,
        })
    }

    fn upload(&mut self, path: &str, bytes: &[u8]) {
        let handle = self.con.upload_file(tsclientlib::ChannelId(0), path, None, bytes.len() as u64, true, false).unwrap();
        let mut to = self.until(|i| match i {
            StreamItem::FileUpload(h, to) if h == handle => Some(to.stream),
            StreamItem::FiletransferFailed(_, e) => panic!("{e}"),
            _ => None,
        });
        self.rt.block_on(async {
            to.write_all(bytes).await.unwrap();
            let _ = to.read(&mut [0; 1]).await; // it hangs up once it has everything
        });
    }

    /// Returns what the others get to know of it.
    fn wear(&mut self, picture: &[u8]) -> String {
        self.upload("/avatar", picture);
        let hash = md5(picture);
        self.tell(command("clientupdate", &[("client_flag_avatar", &hash)])).unwrap();
        hash
    }

    fn leave(mut self) {
        self.con.disconnect(DisconnectOptions::new()).unwrap();
        let Self { rt, con } = &mut self;
        rt.block_on(async { drop(tokio::time::timeout(Duration::from_secs(2), con.events().for_each(|_| async {})).await) });
    }
}

fn md5(bytes: &[u8]) -> String {
    use std::{io::Write, process::*};
    let mut md5 = Command::new("md5sum").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    md5.stdin.take().unwrap().write_all(bytes).unwrap();
    String::from_utf8(md5.wait_with_output().unwrap().stdout).unwrap()[..32].into()
}

fn snapshot<T>(c: &Client, what: &str, pick: impl Fn(&[UserInfo]) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        for e in c.poll_events() {
            match e {
                Event::Snapshot { users, .. } => {
                    if let Some(t) = pick(&users) {
                        return t;
                    }
                }
                e => println!("{e:?}"),
            }
        }
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn get(c: &Client, look: &Look, limit: u64) -> Result<Vec<u8>, Miss> {
    let to = std::env::temp_dir().join(format!("duskhope-look-{}", std::process::id()));
    let rx = c.download_look(look, to.clone(), limit, || {});
    let end = rx.into_iter().find(|t| t.finished).expect("it ends");
    println!("{look:?}: {:?}", end.error);
    let bytes = std::fs::read(&to);
    let _ = std::fs::remove_file(&to);
    end.error.map_or_else(|| Ok(bytes.unwrap()), |e| Err(Miss::of(&e)))
}

#[test]
#[ignore = "needs a TeamSpeak server"]
fn looks_on_teamspeak() {
    const ICON: u32 = 4_198_830_354; // the server says -96136942
    let mut ali = Other::new("ali");
    ali.tell(command("tokenuse", &[("token", &std::env::var("TS_TEST_KEY").expect("TS_TEST_KEY"))])).unwrap();
    let sara = Client::connect_teamspeak(&std::env::var("TS_TEST_ADDR").unwrap(), "sara", "", || {}).unwrap();
    let uid = snapshot(&sara, "ali", |u| u.iter().find(|u| u.name == "ali").and_then(|u| u.uid.clone()));
    let picture: Vec<u8> = (0..150_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let wears = |hash: &str| snapshot(&sara, "the picture", |u| u.iter().find(|u| u.uid.as_ref() == Some(&uid) && u.avatar == hash).map(|_| ()));

    // A group with an icon.
    ali.upload(&format!("/icon_{ICON}"), &picture[..700]);
    assert!(sara.looks().groups.values().any(|g| g.name == "Server Admin" && g.icon == 300));
    ali.tell(command("servergroupadd", &[("name", "Stars"), ("type", "1")])).unwrap();
    let id = |sara: &Client| sara.looks().groups.iter().find(|(_, g)| g.name == "Stars").map(|(id, _)| *id);
    let stars = snapshot(&sara, "the group", |_| id(&sara));
    ali.tell(command("servergroupaddperm", &[("sgid", &stars.to_string()), ("permsid", "i_icon_id"), ("permvalue", "-96136942"), ("permnegated", "0"), ("permskip", "0")])).unwrap();
    let me = ali.con.get_state().unwrap();
    let me = me.clients[&me.own_client].database_id.0.to_string();
    ali.tell(command("servergroupaddclient", &[("sgid", &stars.to_string()), ("cldbid", &me)])).unwrap();
    snapshot(&sara, "ali's icon", |u| u.iter().find(|u| u.groups.contains(&stars) && sara.looks().groups[&stars].icon == ICON).map(|_| ()));
    assert_eq!(get(&sara, &Look::Icon(ICON), 1000), Ok(picture[..700].to_vec()));
    assert_eq!(get(&sara, &Look::Icon(ICON), 699), Err(Miss::None), "too large");

    // Pictures of people, and another one of the same person.
    for picture in [&picture[..], &picture[7..90_000]] {
        let hash = ali.wear(picture);
        wears(&hash);
        assert!(get(&sara, &Look::Person(uid.clone()), 1 << 20).unwrap() == picture);
    }
    ali.tell(command("clientupdate", &[("client_flag_avatar", "")])).unwrap();
    wears("");

    // Many at once, and the server still takes our messages. A download costs nothing of what it allows.
    let started = Instant::now();
    let to = |i| std::env::temp_dir().join(format!("duskhope-look-{}-{i}", std::process::id()));
    let all: Vec<_> = (0..40).map(|i| sara.download_look(&if i % 2 == 0 { Look::Icon(ICON) } else { Look::Icon(5000 + i) }, to(i), 1000, || {})).collect();
    let mut heard = 0;
    for (i, rx) in all.into_iter().enumerate() {
        if i % 5 == 0 {
            sara.send_chat(format!("{i}"));
        }
        let end = rx.into_iter().find(|t| t.finished).unwrap();
        assert_eq!(end.error.as_deref().map(Miss::of), (i % 2 == 1).then_some(Miss::None));
        let _ = std::fs::remove_file(to(i as u32));
        for e in sara.poll_events() {
            match e {
                Event::Chat { .. } => heard += 1,
                Event::ServerError(e) => panic!("{e}"),
                _ => {}
            }
        }
    }
    println!("40 in {:?}, {heard} messages", started.elapsed());
    assert!(heard >= 7);

    // Guests who may not get files.
    let guests = sara.looks().groups.iter().find(|(_, g)| g.name == "Guest" && g.order.1 > 5).map(|(id, _)| id.to_string()).unwrap();
    ali.tell(command("servergroupaddperm", &[("sgid", &guests), ("permsid", "i_ft_file_download_power"), ("permvalue", "-1"), ("permnegated", "0"), ("permskip", "0")])).unwrap();
    // TeamSpeak 3.13 does not mind.
    assert!(matches!(get(&sara, &Look::Icon(ICON), 1000), Ok(_) | Err(Miss::NotAllowed)));

    ali.tell(command("servergroupdel", &[("sgid", &stars.to_string()), ("force", "1")])).unwrap();
    drop(sara);
    ali.leave();
    std::thread::sleep(Duration::from_millis(1500));
}
