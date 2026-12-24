//! The little bit of sway IPC woverview needs: read the tree, focus or
//! close a window, hear about windows opening, closing and changing title.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;

use serde_json::Value;

const RUN_COMMAND: u32 = 0;
const SUBSCRIBE: u32 = 2;
const GET_TREE: u32 = 4;
/// Sway marks event messages with the high bit; this one is about windows.
const WINDOW_EVENT: u32 = 0x8000_0003;
/// "i3-ipc", then the payload length and the message type.
const HEADER: usize = 14;
const SCRATCHPAD: &str = "__i3_scratch";

#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug)]
pub struct Window {
    pub con_id: i64,
    /// The window's ext-foreign-toplevel-list identifier, used to capture it.
    pub identifier: String,
    pub app_id: String,
    pub title: String,
    pub workspace: String,
    /// Where sway put the window, in layout coordinates.
    pub rect: Rect,
    /// Has the focus, or gets it back once a layer surface like a launcher
    /// lets go of it.
    pub focused: bool,
    /// On screen right now: on a visible workspace, and not behind a
    /// fullscreen window or another tab.
    pub visible: bool,
    pub floating: bool,
}

#[derive(Debug, Default)]
pub struct Snapshot {
    /// Ordered by workspace, then top to bottom, then left to right.
    pub windows: Vec<Window>,
    /// Where the focused output sits, in layout coordinates.
    pub focused_output_rect: Rect,
    /// Pixels per layout unit on the focused output.
    pub focused_output_scale: f64,
    pub focused_workspace: Option<String>,
}

impl Snapshot {
    fn from_tree(tree: &Value) -> Self {
        let mut walk = Walk { focused: focused_node(tree), ..Walk::default() };
        walk.visit(tree, "", "");
        walk.windows.sort_by(|(a_ws, a, _), (b_ws, b, _)| {
            a_ws.cmp(b_ws).then(a.y.total_cmp(&b.y)).then(a.x.total_cmp(&b.x))
        });
        let (focused_output_rect, focused_output_scale) = walk
            .outputs
            .iter()
            .find(|(name, ..)| Some(name) == walk.focused_output.as_ref())
            .map_or((Rect::default(), 1.0), |(_, rect, scale)| (*rect, *scale));
        Self {
            windows: walk.windows.into_iter().map(|(.., window)| window).collect(),
            focused_output_rect,
            focused_output_scale,
            focused_workspace: walk.focused_workspace,
        }
    }
}

pub struct Ipc(UnixStream);

impl Ipc {
    pub fn connect() -> io::Result<Self> {
        let path = std::env::var_os("SWAYSOCK")
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "SWAYSOCK is not set; is sway running?"))?;
        Ok(Self(UnixStream::connect(path)?))
    }

    pub fn snapshot(&mut self) -> io::Result<Snapshot> {
        Ok(Snapshot::from_tree(&self.request(GET_TREE, "")?))
    }

    pub fn focus(&mut self, con_id: i64) -> io::Result<()> {
        self.command(&format!("[con_id={con_id}] focus"))
    }

    /// Asks the window to close, as sway's `kill` does. The app may still
    /// ask the user first, or refuse.
    pub fn close(&mut self, con_id: i64) -> io::Result<()> {
        self.command(&format!("[con_id={con_id}] kill"))
    }

    fn command(&mut self, command: &str) -> io::Result<()> {
        let reply = self.request(RUN_COMMAND, command)?;
        match reply[0]["success"].as_bool() {
            Some(true) => Ok(()),
            _ => Err(io::Error::other(format!("sway refused '{command}': {reply}"))),
        }
    }

    /// Turns this connection into a feed of window events, for
    /// `window_events` to read.
    pub fn subscribe_to_windows(mut self) -> io::Result<UnixStream> {
        let reply = self.request(SUBSCRIBE, r#"["window"]"#)?;
        match reply["success"].as_bool() {
            Some(true) => Ok(self.0),
            _ => Err(io::Error::other(format!("sway won't report window events: {reply}"))),
        }
    }

    fn request(&mut self, kind: u32, payload: &str) -> io::Result<Value> {
        let mut message = Vec::with_capacity(HEADER + payload.len());
        message.extend_from_slice(b"i3-ipc");
        message.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
        message.extend_from_slice(&kind.to_ne_bytes());
        message.extend_from_slice(payload.as_bytes());
        self.0.write_all(&message)?;

        let mut header = [0; HEADER];
        self.0.read_exact(&mut header)?;
        let length = u32::from_ne_bytes(header[6..10].try_into().unwrap());
        let mut body = vec![0; length as usize];
        self.0.read_exact(&mut body)?;
        serde_json::from_slice(&body).map_err(io::Error::other)
    }
}

/// A window opening, closing or changing its title, by `con_id`.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowEvent {
    New(i64),
    Closed(i64),
    Renamed(i64, String),
}

/// Takes every complete message off the front of `pending`, bytes read from
/// a connection `subscribe_to_windows` set up, and returns the windows they
/// say opened, closed or changed title. A message cut short stays for the next read.
pub fn window_events(pending: &mut Vec<u8>) -> Vec<WindowEvent> {
    let mut events = Vec::new();
    while pending.len() >= HEADER {
        let length = u32::from_ne_bytes(pending[6..10].try_into().unwrap()) as usize;
        let kind = u32::from_ne_bytes(pending[10..14].try_into().unwrap());
        if pending.len() < HEADER + length {
            break;
        }
        let message: Vec<u8> = pending.drain(..HEADER + length).collect();
        if kind != WINDOW_EVENT {
            continue;
        }
        let Ok(event) = serde_json::from_slice::<Value>(&message[HEADER..]) else {
            continue;
        };
        let Some(id) = event["container"]["id"].as_i64() else {
            continue;
        };
        match event["change"].as_str() {
            Some("new") => events.push(WindowEvent::New(id)),
            Some("close") => events.push(WindowEvent::Closed(id)),
            Some("title") => {
                let title = event["container"]["name"].as_str().unwrap_or_default();
                events.push(WindowEvent::Renamed(id, title.to_owned()));
            }
            _ => {}
        }
    }
    events
}

#[derive(Default)]
struct Walk {
    /// Each window with the position of its workspace in the tree, and
    /// where its container is, borders and title included. Containers side
    /// by side line up exactly; the windows inside them may not, as when
    /// only some have a title bar, or sway hasn't put the borders around one
    /// that just opened.
    windows: Vec<(usize, Rect, Window)>,
    workspaces_seen: usize,
    outputs: Vec<(String, Rect, f64)>,
    /// The id `focused_node` found.
    focused: Option<i64>,
    focused_output: Option<String>,
    focused_workspace: Option<String>,
}

impl Walk {
    fn visit(&mut self, node: &Value, output: &str, workspace: &str) {
        let name = node["name"].as_str().unwrap_or_default();
        let (output, workspace) = match node["type"].as_str() {
            Some("output") => {
                let scale = node["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
                self.outputs.push((name.to_owned(), rect(&node["rect"]), scale));
                (name, workspace)
            }
            Some("workspace") => {
                self.workspaces_seen += 1;
                (output, name)
            }
            _ => (output, workspace),
        };

        let focused = self.focused.is_some() && node["id"].as_i64() == self.focused;
        if focused {
            self.focused_output = Some(output.to_owned());
            self.focused_workspace = Some(workspace.to_owned());
        }

        // Only views have a pid; split containers and workspaces don't.
        if node["pid"].is_number() {
            // The scratchpad sits first in the tree. Show it last.
            let order = if workspace == SCRATCHPAD { usize::MAX } else { self.workspaces_seen };
            self.windows.push((order, rect(&node["rect"]), window(node, workspace, focused)));
        }

        for child in children(node) {
            self.visit(child, output, workspace);
        }
    }
}

fn children(node: &Value) -> impl Iterator<Item = &Value> {
    let tiled = node["nodes"].as_array().into_iter().flatten();
    tiled.chain(node["floating_nodes"].as_array().into_iter().flatten())
}

/// The window or empty workspace that has the focus. Sway flags none as
/// focused while a layer surface, like a launcher, holds the keyboard, so
/// this follows each node's most recently focused child instead.
fn focused_node(tree: &Value) -> Option<i64> {
    let mut node = tree;
    let mut focused = None;
    while let Some(id) = node["focus"][0].as_i64()
        && let Some(child) = children(node).find(|child| child["id"].as_i64() == Some(id))
    {
        focused = Some(id);
        node = child;
    }
    focused
}

fn window(node: &Value, workspace: &str, focused: bool) -> Window {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let app_id = match node["app_id"].as_str() {
        Some(app_id) => app_id.to_owned(),
        None => text(&node["window_properties"]["class"]),
    };
    // `rect` is the container, borders included; `window_rect` is the
    // content inside it.
    let (outer, inner) = (rect(&node["rect"]), rect(&node["window_rect"]));
    Window {
        con_id: node["id"].as_i64().unwrap_or_default(),
        identifier: text(&node["foreign_toplevel_identifier"]),
        app_id,
        title: text(&node["name"]),
        workspace: if workspace == SCRATCHPAD { "scratchpad".to_owned() } else { workspace.to_owned() },
        rect: Rect { x: outer.x + inner.x, y: outer.y + inner.y, width: inner.width, height: inner.height },
        focused,
        visible: node["visible"].as_bool() == Some(true),
        floating: node["type"].as_str() == Some("floating_con"),
    }
}

fn rect(value: &Value) -> Rect {
    let number = |key: &str| value[key].as_f64().unwrap_or_default();
    Rect { x: number("x"), y: number("y"), width: number("width"), height: number("height") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(kind: u32, body: &str) -> Vec<u8> {
        let mut message = b"i3-ipc".to_vec();
        message.extend_from_slice(&(body.len() as u32).to_ne_bytes());
        message.extend_from_slice(&kind.to_ne_bytes());
        message.extend_from_slice(body.as_bytes());
        message
    }

    #[test]
    fn picks_window_changes_out_of_the_event_stream() {
        let mut pending = message(WINDOW_EVENT, r#"{"change": "focus", "container": {"id": 7}}"#);
        pending.extend(message(WINDOW_EVENT, r#"{"change": "new", "container": {"id": 41}}"#));
        pending.extend(message(WINDOW_EVENT, r#"{"change": "close", "container": {"id": 42}}"#));
        pending.extend(message(WINDOW_EVENT, r#"{"change": "title", "container": {"id": 41, "name": "New name"}}"#));
        pending.extend(message(0x8000_0000, r#"{"change": "close", "current": {"id": 3}}"#));
        let late = message(WINDOW_EVENT, r#"{"change": "close", "container": {"id": 9}}"#);
        // The last message comes in two reads.
        pending.extend(&late[..20]);
        let renamed = WindowEvent::Renamed(41, "New name".to_owned());
        assert_eq!(window_events(&mut pending), [WindowEvent::New(41), WindowEvent::Closed(42), renamed]);
        assert_eq!(pending.len(), 20, "the half message waits for the rest");
        pending.extend(&late[20..]);
        assert_eq!(window_events(&mut pending), [WindowEvent::Closed(9)]);
        assert!(pending.is_empty());
    }

    #[test]
    fn finds_the_focus_while_a_layer_surface_holds_it() {
        // No node says it's focused; the `focus` lists still know the order.
        let tree = serde_json::json!({
            "id": 1, "type": "root", "focus": [20, 10], "nodes": [
                {"id": 10, "type": "output", "name": "A", "focus": [11], "nodes": [
                    {"id": 11, "type": "workspace", "name": "1", "focus": [12], "nodes": [
                        {"id": 12, "type": "con", "pid": 1, "name": "left"},
                    ]},
                ]},
                {"id": 20, "type": "output", "name": "B", "scale": 2.0, "focus": [21],
                 "rect": {"x": 1920, "y": 0, "width": 1280, "height": 720}, "nodes": [
                    {"id": 21, "type": "workspace", "name": "2", "focus": [23, 22], "nodes": [
                        {"id": 22, "type": "con", "pid": 2, "name": "tiled"},
                    ], "floating_nodes": [
                        {"id": 23, "type": "floating_con", "pid": 3, "name": "floating"},
                    ]},
                ]},
            ],
        });
        let snapshot = Snapshot::from_tree(&tree);
        assert_eq!(snapshot.focused_workspace.as_deref(), Some("2"));
        assert_eq!((snapshot.focused_output_rect.x, snapshot.focused_output_scale), (1920.0, 2.0));
        let focused: Vec<_> = snapshot.windows.iter().filter(|w| w.focused).map(|w| w.title.as_str()).collect();
        assert_eq!(focused, ["floating"]);
    }
}
