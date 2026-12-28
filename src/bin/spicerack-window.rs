//! The settings window. A program of its own, so it costs nothing while closed.
#[path = "../secret.rs"]
mod secret;

use dbus::blocking::Connection;
use gtk::prelude::*;
use gtk::{glib, Align, Orientation};
use serde_json::{json, Value as Json};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

const NAME: &str = "com.djvryt.SpiceRack";

fn call<R: dbus::arg::ReadAll, A: dbus::arg::AppendAll>(bus: &Connection, m: &str, a: A) -> Option<R> {
    bus.with_proxy(NAME, "/", Duration::from_secs(1)).method_call(NAME, m, a).ok()
}
fn state(bus: &Connection) -> Option<Json> {
    let (s,): (String,) = call(bus, "State", ())?;
    serde_json::from_str(&s).ok()
}
fn set(bus: &Connection, id: &str, key: &str, v: Json) {
    let _: Option<()> = call(bus, "Set", (id, key, v.to_string()));
}

fn label(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_line_wrap(true);
    if !class.is_empty() {
        l.style_context().add_class(class);
    }
    l
}

/// The parts of one extension that change while the window is open.
struct Row {
    id: String,
    switch: gtk::Switch,
    cost: gtk::Label,
    busy: Rc<Cell<bool>>, // set while the program, not the person, moves the switch
}

fn explain(p: &str) -> &str {
    match p {
        "sound" => "listen to the player's own sound to find the beat. Nothing is recorded.",
        "lyrics" => "look up lyrics at lrclib.net. It sends the song's title and artist.",
        "cover" => "download the song's cover picture from the address the player gives.",
        "translate" => "send lyrics to Google Gemini to translate them, with your own key, when you pick a language.",
        other => other,
    }
}

fn setting(bus: &Rc<Connection>, id: &str, s: &Json, now: &Json) -> gtk::Box {
    let line = gtk::Box::new(Orientation::Horizontal, 12);
    let name = label(s["label"].as_str().unwrap_or(""), "");
    let key = s["key"].as_str().unwrap_or("").to_string();
    line.pack_start(&name, true, true, 0);
    let (b, id) = (bus.clone(), id.to_string());
    let send = move |v: Json| set(&b, &id, &key, v);
    let control: gtk::Widget = match s["kind"].as_str() {
        Some("number") => {
            let step = s["step"].as_f64().filter(|x| *x > 0.0).unwrap_or(1.0);
            let w = gtk::SpinButton::with_range(s["min"].as_f64().unwrap_or(0.0), s["max"].as_f64().unwrap_or(100.0), step);
            w.set_value(now.as_f64().unwrap_or(0.0));
            w.connect_value_changed(move |w| send(json!(w.value())));
            w.upcast()
        }
        Some("toggle") => {
            let w = gtk::Switch::new();
            w.set_active(now == true);
            w.connect_active_notify(move |w| send(json!(w.is_active())));
            w.upcast()
        }
        Some("choice") => {
            let w = gtk::ComboBoxText::new();
            for o in s["options"].as_array().into_iter().flatten().filter_map(|o| o.as_str()) {
                w.append(Some(o), o);
            }
            w.set_active_id(now.as_str());
            w.connect_changed(move |w| {
                if let Some(o) = w.active_id() {
                    send(json!(o.as_str()));
                }
            });
            w.upcast()
        }
        _ => {
            let both = gtk::Box::new(Orientation::Horizontal, 6);
            let pick = gtk::FileChooserButton::new("Choose a video or GIF", gtk::FileChooserAction::Open);
            if let Some(f) = now.as_str().filter(|f| !f.is_empty()) {
                pick.set_filename(f);
            }
            let clear = gtk::Button::with_label("Use the built-in one");
            let send = Rc::new(send);
            let (s2, p2) = (send.clone(), pick.clone());
            pick.connect_file_set(move |p| {
                if let Some(f) = p.filename() {
                    send(json!(f.to_string_lossy()));
                }
            });
            clear.connect_clicked(move |_| {
                p2.unselect_all();
                s2(json!(""));
            });
            both.add(&pick);
            both.add(&clear);
            both.upcast()
        }
    };
    name.set_mnemonic_widget(Some(&control)); // read aloud together
    control.set_valign(Align::Center);
    line.pack_end(&control, false, false, 0);
    line
}

fn extension(win: &gtk::Window, bus: &Rc<Connection>, e: &Json) -> (gtk::Box, Row) {
    let id = e["id"].as_str().unwrap_or("").to_string();
    let all = gtk::Box::new(Orientation::Vertical, 8);
    let head = gtk::Box::new(Orientation::Horizontal, 12);
    let words = gtk::Box::new(Orientation::Vertical, 2);
    let title = e["name"].as_str().unwrap_or(&id).to_string();
    words.add(&label(&title, "title"));
    words.add(&label(e["about"].as_str().unwrap_or(""), "dim-label"));
    let cost = label("", "cost");
    words.add(&cost);
    let switch = gtk::Switch::new();
    switch.set_active(e["on"] == true);
    switch.set_valign(Align::Center);
    if let Some(a) = switch.accessible() {
        a.set_name(&format!("{title} on or off"));
    }
    let busy = Rc::new(Cell::new(false));
    let needs: Vec<String> = e["missing"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(String::from)).collect();
    let agreed = Cell::new(needs.is_empty());
    let (b, i, w, own) = (bus.clone(), id.clone(), win.clone(), busy.clone());
    switch.connect_state_set(move |s, on| {
        if own.get() {
            return glib::Propagation::Proceed;
        }
        if on && !agreed.get() {
            let list: String = needs.iter().map(|p| format!("\n• {}", explain(p))).collect();
            let ask = gtk::MessageDialog::new(Some(&w), gtk::DialogFlags::MODAL, gtk::MessageType::Question, gtk::ButtonsType::None, &format!("{title} wants to:{list}"));
            ask.add_button("Don't allow", gtk::ResponseType::No);
            ask.add_button("Allow", gtk::ResponseType::Yes);
            let yes = ask.run() == gtk::ResponseType::Yes;
            unsafe { ask.destroy() };
            if !yes {
                s.set_active(false);
                return glib::Propagation::Stop;
            }
            agreed.set(true);
        }
        set(&b, &i, "on", json!(on));
        glib::Propagation::Proceed
    });
    head.pack_start(&words, true, true, 0);
    head.pack_end(&switch, false, false, 0);
    all.add(&head);

    let inside = gtk::Box::new(Orientation::Vertical, 8);
    inside.set_margin_top(8);
    inside.set_margin_start(16);
    for s in e["settings"].as_array().into_iter().flatten() {
        inside.add(&setting(bus, &id, s, &e["values"][s["key"].as_str().unwrap_or("")]));
    }
    for s in [
        json!({"key": "_stick", "label": "Stick to the player's window", "kind": "toggle"}),
        json!({"key": "_smooth", "label": "Stay smooth while Blender or a game runs", "kind": "toggle"}),
        json!({"key": "_anchor", "label": "Spot", "kind": "choice", "options": ["beside-right", "beside-left", "top-left", "top", "top-right", "center", "bottom-left", "bottom", "bottom-right"]}),
        json!({"key": "_x", "label": "Move right (+) or left (-)", "kind": "number", "min": -4000, "max": 4000, "step": 10}),
        json!({"key": "_y", "label": "Move down (+) or up (-)", "kind": "number", "min": -4000, "max": 4000, "step": 10}),
        json!({"key": "_scale", "label": "Size", "kind": "number", "min": 0.25, "max": 4, "step": 0.05}),
    ] {
        inside.add(&setting(bus, &id, &s, &e["values"][s["key"].as_str().unwrap()]));
    }
    let more = gtk::Expander::new(Some("Settings"));
    more.add(&inside);
    all.add(&more);
    (all, Row { id, switch, cost, busy })
}

/// Where the person pastes the Gemini key. It goes straight into the password store and is not shown again.
fn key_box() -> gtk::Box {
    let all = gtk::Box::new(Orientation::Vertical, 6);
    all.add(&label("Gemini key, for translated lyrics", "title"));
    let state = label("", "dim-label");
    let tell = |s: &gtk::Label, there: bool| s.set_text(if there { "A key is saved in your password store." } else { "Paste your key from aistudio.google.com here. It is stored encrypted on this computer." });
    tell(&state, secret::get("gemini").is_some());
    let line = gtk::Box::new(Orientation::Horizontal, 6);
    let entry = gtk::Entry::new();
    entry.set_visibility(false);
    entry.set_input_purpose(gtk::InputPurpose::Password);
    entry.set_placeholder_text(Some("Key"));
    if let Some(a) = entry.accessible() {
        a.set_name("Gemini key");
    }
    let save = gtk::Button::with_label("Save");
    let remove = gtk::Button::with_label("Remove");
    line.pack_start(&entry, true, true, 0);
    line.add(&save);
    line.add(&remove);
    let keep = move |entry: &gtk::Entry, state: &gtk::Label, value: &str| match secret::set("gemini", value) {
        Ok(()) => {
            entry.set_text("");
            tell(state, !value.is_empty());
        }
        Err(e) => state.set_text(&format!("That did not work: {e}")),
    };
    let (e, s) = (entry.clone(), state.clone());
    save.connect_clicked(move |_| {
        let v = e.text().trim().to_string();
        if !v.is_empty() {
            keep(&e, &s, &v);
        }
    });
    let b = save.clone();
    entry.connect_activate(move |_| b.clicked());
    let (e, s) = (entry, state.clone());
    remove.connect_clicked(move |_| keep(&e, &s, ""));
    all.add(&line);
    all.add(&state);
    all
}

fn main() {
    if gtk::init().is_err() {
        eprintln!("no desktop to show a window on");
        std::process::exit(1);
    }
    let bus = Rc::new(Connection::new_session().expect("no message bus"));
    let css = gtk::CssProvider::new();
    let _ = css.load_from_data(b".title { font-weight: bold; font-size: 115%; } .cost { font-feature-settings: 'tnum'; } .problem { color: @error_color; }");
    if let Some(s) = gtk::gdk::Screen::default() {
        gtk::StyleContext::add_provider_for_screen(&s, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let win = gtk::Window::new(gtk::WindowType::Toplevel);
    win.set_title("SpiceRack");
    win.set_default_size(520, 460);
    if let Ok(i) = gtk::gdk_pixbuf::Pixbuf::from_read(std::io::Cursor::new(include_bytes!("../../assets/icon.png").as_slice())) {
        win.set_icon(Some(&i));
    }
    let page = gtk::Box::new(Orientation::Vertical, 16);
    page.set_border_width(18);
    let song = label("", "title");
    let total = label("", "cost");
    let list = gtk::Box::new(Orientation::Vertical, 20);
    page.add(&song);
    page.add(&total);
    page.add(&list);
    page.add(&key_box());
    let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).build();
    scroll.add(&page);
    win.add(&scroll);
    win.connect_delete_event(|_, _| {
        gtk::main_quit();
        glib::Propagation::Proceed
    });

    let rows: Rc<RefCell<Vec<Row>>> = Default::default();
    let shape: Rc<RefCell<Json>> = Default::default();
    let w = win.clone();
    let update = move || {
        let Some(s) = state(&bus) else {
            song.set_text("SpiceRack is not running");
            total.set_text("Start it from the menu, then this window fills in.");
            return glib::ControlFlow::Continue;
        };
        let p = &s["player"];
        song.set_text(&match p["title"].as_str() {
            Some(t) if !t.is_empty() => format!("{t}, {}", p["artist"].as_str().unwrap_or("")),
            _ => "No music player is open".into(),
        });
        let quiet = s["quiet"].as_str().map(|q| format!("  Quiet mode, because {q} is running.")).unwrap_or_default();
        total.set_text(&format!("SpiceRack uses {:.1}% of one core and {:.0} MB.{quiet}", s["cpu"].as_f64().unwrap_or(0.0), s["memory"].as_f64().unwrap_or(0.0)));

        // the rows are only rebuilt when an extension comes, goes or is edited
        let all = s["extensions"].as_array().cloned().unwrap_or_default();
        let now: Json = all.iter().map(|e| json!([e["id"], e["name"], e["about"], e["settings"]])).collect();
        if *shape.borrow() != now {
            *shape.borrow_mut() = now;
            list.foreach(|c| list.remove(c));
            let mut r = rows.borrow_mut();
            r.clear();
            for e in &all {
                let (b, row) = extension(&w, &bus, e);
                list.add(&b);
                r.push(row);
            }
            if all.is_empty() {
                list.add(&label("No extensions are installed yet.", ""));
            }
            list.show_all();
        }
        for (row, e) in rows.borrow().iter().zip(&all).filter(|(r, e)| e["id"] == r.id.as_str()) {
            let bad = e["error"].as_str();
            row.cost.set_text(&match bad {
                Some(why) => format!("Switched off because of a problem: {why}"),
                None if e["on"] != true => "Off".into(),
                None if e["in_sight"] != true => "On, but out of sight. Uses nothing.".into(),
                None => format!("{:.2}% of one core, {} pictures a second", e["cpu"].as_f64().unwrap_or(0.0), e["fps"]),
            });
            let c = row.cost.style_context();
            if bad.is_some() { c.add_class("problem") } else { c.remove_class("problem") }
            let on = e["on"] == true && bad.is_none();
            if row.switch.is_active() != on {
                row.busy.set(true);
                row.switch.set_active(on);
                row.busy.set(false);
            }
        }
        glib::ControlFlow::Continue
    };
    update();
    glib::timeout_add_local(Duration::from_secs(1), update);
    win.show_all();
    gtk::main();
}
