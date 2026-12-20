//! The phone over Bluetooth, through BlueZ: pairing, which phone plays, and its player (AVRCP) for track info
//! and buttons. Its audio needs nothing here: WirePlumber plays it on the default output.
//!
//! One phone at a time, like a car radio: once one is connected, the other paired phones are blocked, so BlueZ
//! refuses them outright (connections it starts itself included) and nobody's phone plays over it. They stay
//! paired. With none connected, any paired phone may connect. On the local source, all phones are blocked.
use crate::{AppWindow, BtDevice, BtState};
use slint::{ComponentHandle, Model, VecModel, Weak};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use zbus::fdo::ObjectManagerProxy;
use zbus::{Connection, ObjectPath, OwnedVariant, Proxy, block_on, connection, fdo, interface};

const AGENT: &str = "/nowa/agent";

/// Connects the library's Bluetooth side; none when there's no BlueZ to talk to, and then the source switch
/// stays hidden.
pub fn start(ui: &AppWindow) -> Option<Bluetooth> {
    // bluetoothd may still be getting on the bus when the dash starts
    let mut tries = 0;
    let bt = loop {
        match Bluetooth::new(ui.as_weak()) {
            Ok(bt) => break bt,
            Err(e) if tries == 4 => {
                eprintln!("bluetooth: {e}");
                return None;
            }
            Err(_) => tries += 1,
        }
        thread::sleep(Duration::from_millis(500));
    };
    // the buttons show at once; the rest of the page follows BlueZ with the next poll
    let state = ui.global::<BtState>();
    state.set_available(true);
    let b = bt.clone();
    state.on_pairing(move |on| {
        b.ui.unwrap().global::<BtState>().set_is_pairing(on);
        b.discoverable(on);
    });
    let b = bt.clone();
    state.on_select(move |device| {
        b.ui.unwrap()
            .global::<BtState>()
            .set_connecting(device.clone());
        b.select(device.into());
    });
    let b = bt.clone();
    state.on_remove(move |device| b.remove(device.into()));
    Some(bt)
}

/// zbus is async only: each method here runs its calls in `block_on` on the thread that calls it (never one
/// of the agent's, which zbus runs itself). Between calls, zbus's helper thread keeps the agent answering.
#[derive(Clone)]
pub struct Bluetooth {
    conn: Connection,
    ui: Weak<AppWindow>,
    /// the phone picked in the library while it connects, else empty: [`Bluetooth::poll`] leaves the phones
    /// alone meanwhile
    connecting: Arc<Mutex<String>>,
}

/// What the phone is playing.
#[derive(Default)]
pub struct Playing {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// seconds
    pub duration: u64,
    pub position: u64,
    pub playing: bool,
}

impl Bluetooth {
    fn new(ui: Weak<AppWindow>) -> zbus::Result<Self> {
        block_on(async {
            let conn = connection::Builder::system()
                .serve_at(AGENT, Agent)
                // zbus waits forever by default, and a stuck bluetoothd would freeze the screen
                .method_timeout(Duration::from_secs(25))
                .build()
                .await?;
            let agents =
                Proxy::new(&conn, "org.bluez", "/org/bluez", "org.bluez.AgentManager1").await?;
            let agent = ObjectPath::from_static_str_unchecked(AGENT);
            agents
                .call_method("RegisterAgent", &(&agent, "NoInputNoOutput"))
                .await?;
            agents
                .call_method("RequestDefaultAgent", &(&agent,))
                .await?;
            Ok(Self {
                conn,
                ui,
                connecting: Default::default(),
            })
        })
    }

    /// Lets new phones find and pair with this one, on every adapter (there's usually one, whatever it's called).
    /// BlueZ turns it off by itself after its DiscoverableTimeout, 3 minutes by default.
    pub fn discoverable(&self, on: bool) {
        let conn = self.conn.clone();
        background(format!("pairing {on}"), async move {
            for (path, ifaces) in objects(&conn).await? {
                if !ifaces.contains_key("org.bluez.Adapter1") {
                    continue;
                }
                let adapter = Proxy::new(&conn, "org.bluez", path, "org.bluez.Adapter1").await?;
                adapter.set_property("Pairable", on).await?;
                adapter.set_property("Discoverable", on).await?;
            }
            Ok(())
        });
    }

    /// Makes a paired phone the one that plays: disconnects the others and connects it. In the background,
    /// because connecting a phone that's out of range takes a while to give up.
    pub fn select(&self, device: String) {
        let (conn, connecting) = (self.conn.clone(), self.connecting.clone());
        *connecting.lock().unwrap() = device.clone();
        background(format!("connect {device}"), async move {
            let connected = async {
                let_in(&conn, &objects(&conn).await?, |p| p == device).await?;
                Proxy::new(&conn, "org.bluez", device.as_str(), "org.bluez.Device1")
                    .await?
                    .call_method("Connect", &())
                    .await?;
                Ok(())
            }
            .await;
            connecting.lock().unwrap().clear();
            connected
        });
    }

    /// Unpairs a device and forgets it.
    pub fn remove(&self, device: String) {
        let conn = self.conn.clone();
        background(format!("remove {device}"), async move {
            Proxy::new(&conn, "org.bluez", adapter(&device), "org.bluez.Adapter1")
                .await?
                .call_method("RemoveDevice", &(ObjectPath::try_from(device.as_str())?,))
                .await?;
            Ok(())
        });
    }

    /// Called every half second: shows BlueZ's side on the library page, keeps to one phone (see the top of
    /// this file) and, on Bluetooth (`on`), returns what the connected phone plays. Missing tags read as
    /// "None", like the library's.
    pub fn poll(&self, on: bool) -> Option<Playing> {
        let objects = block_on(objects(&self.conn)).ok()?;
        let pairing = self.show(&objects);
        // the phones are left alone while one picked in the library connects, and while pairing: a new phone
        // is paired a moment before it connects, and the agent lets it in then
        if self.connecting.lock().unwrap().is_empty() && !pairing {
            let connected = objects.iter().find_map(|(path, ifaces)| {
                let d = ifaces.get("org.bluez.Device1")?;
                (sends_audio(d) && flag(d, "Connected")).then_some(path.as_str())
            });
            let allowed = |p: &str| on && connected.is_none_or(|c| c == p);
            if let Err(e) = block_on(let_in(&self.conn, &objects, allowed)) {
                eprintln!("bluetooth: phones: {e}");
            }
        }
        if !on {
            return None;
        }
        let (_, player) = player(objects)?;
        let track: Props = player.get("Track")?.try_clone().ok()?.try_into().ok()?;
        let tag = |k| match text(&track, k) {
            s if s.is_empty() => "None".into(),
            s => s,
        };
        let secs = |p: &Props, k| {
            p.get(k)
                .and_then(|v| v.downcast_ref::<u32>().ok())
                .unwrap_or(0) as u64
                / 1000
        };
        Some(Playing {
            title: tag("Title"),
            artist: tag("Artist"),
            album: tag("Album"),
            duration: secs(&track, "Duration"),
            position: secs(&player, "Position"),
            playing: text(&player, "Status") == "playing",
        })
    }

    /// The library page's Bluetooth side: paired devices by name, whether it's pairing (returned too), and the
    /// name phones see.
    fn show(&self, objects: &fdo::ManagedObjects) -> bool {
        let (mut devices, mut pairing, mut name) = (Vec::new(), false, String::new());
        for (path, ifaces) in objects {
            if let Some(a) = ifaces.get("org.bluez.Adapter1") {
                pairing |= flag(a, "Discoverable");
                if name.is_empty() {
                    name = text(a, "Alias");
                }
            }
            if let Some(d) = ifaces.get("org.bluez.Device1")
                && flag(d, "Paired")
            {
                devices.push(BtDevice {
                    path: path.as_str().into(),
                    name: text(d, "Alias").into(),
                    connected: flag(d, "Connected"),
                });
            }
        }
        // by name, then path: BlueZ lists objects in no set order, and two phones of one name would swap places
        devices.sort_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
        let connecting = self.connecting.lock().unwrap().clone();
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            let state = ui.global::<BtState>();
            state.set_is_pairing(pairing);
            state.set_name(name.into());
            state.set_connecting(connecting.into());
            // only when it changed: a new list rebuilds every row
            if !state.get_devices().iter().eq(devices.iter().cloned()) {
                state.set_devices(Rc::new(VecModel::from(devices)).into());
            }
        });
        pairing
    }

    /// Presses a button on the phone's player: Play, Pause, Next or Previous. In the background: the phone
    /// answers over the air, slowly when it's far.
    pub fn press(&self, button: &'static str) {
        let conn = self.conn.clone();
        background(button.into(), async move {
            if let Some((path, _)) = player(objects(&conn).await?) {
                Proxy::new(&conn, "org.bluez", path.as_str(), "org.bluez.MediaPlayer1")
                    .await?
                    .call_method(button, &())
                    .await?;
            }
            Ok(())
        });
    }
}

/// Runs BlueZ calls on a thread of their own, logging what fails.
fn background(what: String, calls: impl Future<Output = zbus::Result<()>> + Send + 'static) {
    thread::spawn(move || {
        if let Err(e) = block_on(calls) {
            eprintln!("bluetooth: {what}: {e}");
        }
    });
}

/// The adapter a device is on: BlueZ puts devices under it, `/org/bluez/hci0/dev_…`.
fn adapter(device: &str) -> &str {
    device
        .rsplit_once('/')
        .map_or(device, |(adapter, _)| adapter)
}

/// The connected phone's player. A phone can have one per media app, and for a moment after a phone takes
/// over, two phones can be connected. So: the one that has music (playing, then paused), then one its phone
/// says is in use (MediaControl1's Player), then by path. Always the same pick for the same state: BlueZ
/// lists objects in no set order, and the page would flick between players.
fn player(objects: fdo::ManagedObjects) -> Option<(String, Props)> {
    let in_use: HashSet<String> = objects
        .values()
        .filter_map(|ifaces| {
            let path = ifaces.get("org.bluez.MediaControl1")?.get("Player")?;
            Some(path.downcast_ref::<ObjectPath>().ok()?.to_string())
        })
        .collect();
    objects
        .into_iter()
        .filter_map(|(path, mut ifaces)| {
            Some((path.to_string(), ifaces.remove("org.bluez.MediaPlayer1")?))
        })
        .max_by_key(|(path, p)| {
            let music = match text(p, "Status").as_str() {
                "playing" => 2,
                "paused" => 1,
                _ => 0,
            };
            (
                music,
                in_use.contains(path),
                std::cmp::Reverse(path.clone()),
            )
        })
}

async fn objects(conn: &Connection) -> fdo::Result<fdo::ManagedObjects> {
    ObjectManagerProxy::new(conn, "org.bluez", "/")
        .await?
        .get_managed_objects()
        .await
}

type Props = HashMap<String, OwnedVariant>;

fn flag(props: &Props, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| v.downcast_ref::<bool>().ok())
        .unwrap_or(false)
}

fn text(props: &Props, key: &str) -> String {
    props
        .get(key)
        .and_then(|v| v.downcast_ref::<String>().ok())
        .unwrap_or_default()
}

/// Answers BlueZ for pairing with no screen prompt ("just works"), only while the adapter is discoverable,
/// so nobody else can pair once the time is up. A newly paired phone takes over right away, from one that's
/// connected too. BlueZ only asks about devices that aren't trusted, so outside pairing it turns them away.
struct Agent;

#[interface(name = "org.bluez.Agent1")]
impl Agent {
    async fn request_authorization(
        &self,
        #[zbus(connection)] conn: &Connection,
        device: ObjectPath<'_>,
    ) -> fdo::Result<()> {
        allow(conn, &device).await
    }

    async fn request_confirmation(
        &self,
        #[zbus(connection)] conn: &Connection,
        device: ObjectPath<'_>,
        _passkey: u32,
    ) -> fdo::Result<()> {
        allow(conn, &device).await
    }

    async fn authorize_service(
        &self,
        #[zbus(connection)] conn: &Connection,
        device: ObjectPath<'_>,
        uuid: String,
    ) -> fdo::Result<()> {
        async {
            allow(conn, &device).await?;
            let_in(conn, &objects(conn).await?, |p| p == device.as_str()).await
        }
        .await
        // the only trace of a phone turned away
        .inspect(|_| eprintln!("bluetooth: let {device} in for {uuid}"))
        .inspect_err(|e| eprintln!("bluetooth: turned {device} away for {uuid}: {e}"))
    }

    fn release(&self) {}
    fn cancel(&self) {}
}

/// Only while the adapter the phone is on is discoverable.
async fn allow(conn: &Connection, device: &ObjectPath<'_>) -> fdo::Result<()> {
    let adapter = Proxy::new(
        conn,
        "org.bluez",
        adapter(device.as_str()),
        "org.bluez.Adapter1",
    )
    .await?;
    if adapter.get_property::<bool>("Discoverable").await? {
        Ok(())
    } else {
        // any error rejects; BlueZ only reads that it failed
        Err(fdo::Error::AccessDenied("not pairing".into()))
    }
}

/// Lets in the phones `allowed` picks: trusted and unblocked. Blocks the others, which disconnects them.
/// Other kinds of device, like headphones on a laptop, are left as they are.
/// Only sets what isn't so already, so calling it again changes nothing.
async fn let_in(
    conn: &Connection,
    objects: &fdo::ManagedObjects,
    allowed: impl Fn(&str) -> bool,
) -> fdo::Result<()> {
    for (path, ifaces) in objects {
        let Some(d) = ifaces.get("org.bluez.Device1").filter(|d| sends_audio(d)) else {
            continue;
        };
        let on = allowed(path.as_str());
        let proxy = Proxy::new(conn, "org.bluez", path.clone(), "org.bluez.Device1").await?;
        for (key, value) in [("Blocked", !on), ("Trusted", on)] {
            if flag(d, key) != value {
                proxy.set_property(key, value).await?;
            }
        }
    }
    Ok(())
}

/// Phones: devices with the A2DP source role, that play into this one.
fn sends_audio(device: &Props) -> bool {
    const A2DP_SOURCE: &str = "0000110a-0000-1000-8000-00805f9b34fb";
    device
        .get("UUIDs")
        .and_then(|v| <Vec<String>>::try_from(v.try_clone().ok()?).ok())
        .is_some_and(|uuids| uuids.iter().any(|u| u == A2DP_SOURCE))
}
