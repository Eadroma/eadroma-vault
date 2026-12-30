mod device;
mod vault;
use gtk::{gdk, gio, glib, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use vault::{Vault, code_at, entry_otp, remaining, remove_otp, seed_uri};
use zeroize::Zeroizing;
/// Panel shown and untouched this long: the process quits, which frees the session.
const IDLE_VISIBLE: Duration = Duration::from_secs(5 * 60);
/// Panel hidden this long: same.
const IDLE_HIDDEN: Duration = Duration::from_secs(2 * 60);
/// Period of the single idle check.
const IDLE_CHECK_SECS: u32 = 5;
/// Debug builds only: `visible,hidden` idle limits in seconds, to check the lock on screen.
/// Release builds ignore it and always use the constants above.
#[cfg(debug_assertions)]
const TEST_IDLE_VAR: &str = "EADROMA_VAULT_TEST_IDLE_SECS";
type Session = Rc<RefCell<(Vault, Zeroizing<String>)>>;
/// The idle limits (visible, hidden).
fn idle_limits() -> (Duration, Duration) {
    #[cfg(debug_assertions)]
    if let Some((v, h)) = std::env::var(TEST_IDLE_VAR).ok().and_then(|s| {
        let (v, h) = s.split_once(',')?;
        Some((v.parse().ok()?, h.parse().ok()?))
    }) {
        return (Duration::from_secs(v), Duration::from_secs(h));
    }
    (IDLE_VISIBLE, IDLE_HIDDEN)
}
/// Time since boot, suspend included (`CLOCK_BOOTTIME`): a laptop woken up after the limit
/// finds the vault closed. Never use `CLOCK_MONOTONIC` (nor `Instant`, which reads it) for the
/// idle lock: it stops during suspend, so hours of sleep would not count as idle time.
fn now_boottime() -> Option<Duration> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) } != 0 {
        return None;
    }
    Some(Duration::new(
        u64::try_from(ts.tv_sec).ok()?,
        u32::try_from(ts.tv_nsec).ok()?,
    ))
}
/// Whether the session has been idle too long: `last` and `now` are boot times, `limits`
/// the (visible, hidden) idle limits.
fn expired(last: Duration, now: Duration, visible: bool, limits: (Duration, Duration)) -> bool {
    let (shown, hidden) = limits;
    now.saturating_sub(last) >= if visible { shown } else { hidden }
}
/// What an action (key, click, motion, showing or hiding the panel) does.
#[derive(Debug, PartialEq)]
enum Touch {
    /// Within the limit: the idle clock restarts.
    Reset,
    /// Already past the limit (an action right after waking up, before the next check):
    /// the session is closed instead of being revived.
    Quit,
}
fn on_action(last: Duration, now: Duration, visible: bool, limits: (Duration, Duration)) -> Touch {
    if expired(last, now, visible, limits) {
        Touch::Quit
    } else {
        Touch::Reset
    }
}
/// `omarchy-shell lock isLocked` output: only an exact `true` means locked. An error, a
/// timeout or any other output keeps the vault open; the idle lock is the safety net.
fn locked(stdout: &[u8]) -> bool {
    stdout.strip_suffix(b"\n").unwrap_or(stdout) == b"true"
}
/// The only way to hide the panel: outside click, Masquer, Escape, focus loss without
/// layer shell. The idle clock restarts on the short limit.
fn hide(w: &impl IsA<gtk::Widget>) {
    w.set_visible(false)
}
fn clear(panel: &gtk::Box) {
    while let Some(w) = panel.first_child() {
        panel.remove(&w)
    }
    // Removing the focused widget can lose the release of the key that led here (Enter to
    // unlock). A key still down sets its bit again when it repeats.
    HELD.set(0);
}
/// Total width of the panel, padding and border included. It does not change between
/// screens: labels wrap or ellipsize instead of widening it.
const PANEL_WIDTH: i32 = 408;
/// A label that wraps to the panel width, within words too (paths have no spaces).
fn label(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    // A wrapping label asks for this many characters at most: it takes the width the
    // panel gives it rather than its whole text on one line.
    l.set_max_width_chars(1);
    l.set_xalign(0.);
    l
}
fn button(text: &str, f: impl Fn() + 'static) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.connect_clicked(move |_| f());
    b
}
fn copy(text: &str) -> bool {
    let Some(display) = gdk::Display::default() else {
        return false;
    };
    let cb = display.clipboard();
    let provider = gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_bytes(
            "x-kde-passwordManagerHint",
            &glib::Bytes::from_static(b"secret"),
        ),
        gdk::ContentProvider::for_bytes(
            "text/plain;charset=utf-8",
            &glib::Bytes::from(text.as_bytes()),
        ),
        gdk::ContentProvider::for_bytes("text/plain", &glib::Bytes::from(text.as_bytes())),
    ]);
    if cb.set_content(Some(&provider)).is_err() {
        return false;
    }
    glib::timeout_add_local_once(Duration::from_secs(15), move || {
        if cb.content().as_ref() == Some(&provider) {
            let _ = cb.set_content(None::<&gdk::ContentProvider>);
        }
    });
    true
}
fn copy_message(copied: bool) -> &'static str {
    if copied {
        "Copié · disponible pendant 15 s maximum"
    } else {
        "Copie impossible"
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
const SKIPPED_SHOWN: usize = 5;
const SKIPPED_TITLE_CHARS: usize = 40;
/// One-line summary of the imported entries whose 2FA was skipped.
fn skipped_head(count: usize) -> String {
    if count == 1 {
        "1 entrée 2FA ignorée : format non pris en charge".to_owned()
    } else {
        format!("{count} entrées 2FA ignorées : format non pris en charge")
    }
}
/// Their titles, shown on demand: never the secret, cut so a long list or title cannot push
/// the panel off screen.
fn skipped_details(skipped: &[String]) -> String {
    let mut lines = vec![];
    for title in skipped.iter().take(SKIPPED_SHOWN) {
        let one_line: String = title
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let mut short: String = one_line.chars().take(SKIPPED_TITLE_CHARS).collect();
        if one_line.chars().count() > SKIPPED_TITLE_CHARS {
            short.push('…');
        }
        lines.push(short);
    }
    match skipped.len().saturating_sub(SKIPPED_SHOWN) {
        0 => {}
        1 => lines.push("et 1 autre".to_owned()),
        n => lines.push(format!("et {n} autres")),
    }
    lines.join("\n")
}
/// The import notice: one line, « Voir » unfolds the titles, « Fermer » removes it.
fn skipped_notice(skipped: &[String]) -> gtk::Box {
    let notice = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let head = label(&skipped_head(skipped.len()));
    head.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    let details = label(&skipped_details(skipped));
    details.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    details.set_visible(false);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let shown = details.clone();
    let see = gtk::Button::with_label("Voir");
    see.connect_clicked(move |b| {
        let open = !shown.is_visible();
        shown.set_visible(open);
        b.set_label(if open { "Replier" } else { "Voir" });
    });
    actions.append(&see);
    let n = notice.clone();
    actions.append(&button("Fermer", move || {
        if let Some(parent) = n.parent().and_downcast::<gtk::Box>() {
            parent.remove(&n)
        }
    }));
    notice.append(&head);
    notice.append(&actions);
    notice.append(&details);
    notice
}
const EDITOR_HINT: &str = "Les champs secrets vides restent inchangés.";
/// No confirmation is taken in the second after arming (double click, held Enter).
const CONFIRM_DELAY: Duration = Duration::from_secs(1);
/// How often `hold` looks at `HELD` once `CONFIRM_DELAY` is over and a key is still down.
const HELD_CHECK: Duration = Duration::from_millis(50);
thread_local! {
    /// Activation keys (Enter, Space) held down in the panel, one bit each.
    static HELD: Cell<u8> = const { Cell::new(0) };
}
/// Bit of an activation key in `HELD`, or 0 for other keys.
fn activation_bit(key: gdk::Key) -> u8 {
    match key {
        gdk::Key::Return | gdk::Key::ISO_Enter => 1,
        gdk::Key::KP_Enter => 2,
        gdk::Key::space | gdk::Key::KP_Space => 4,
        _ => 0,
    }
}
/// `HELD` after a press or a release of `key`. Repeats are presses too.
fn held_after(held: u8, key: gdk::Key, pressed: bool) -> u8 {
    if pressed {
        held | activation_bit(key)
    } else {
        held & !activation_bit(key)
    }
}
/// Greys `b` for `CONFIRM_DELAY` after it appears or changes into a confirmation, then
/// until Enter and Space are released, so a click or a held key meant for what was there
/// before cannot trigger it. `back` runs when it is enabled again.
fn hold(b: &gtk::Button, back: impl FnOnce() + 'static) {
    let focused = b.has_focus();
    b.set_sensitive(false);
    let weak = b.downgrade();
    let enable = move || {
        let Some(b) = weak.upgrade() else {
            return;
        };
        b.set_sensitive(true);
        back();
        // If greying took the keyboard focus away, give it back unless it went elsewhere.
        if focused && b.root().is_some_and(|r| r.focus().is_none()) {
            b.grab_focus();
        }
    };
    glib::timeout_add_local_once(CONFIRM_DELAY, move || {
        if HELD.get() == 0 {
            return enable();
        }
        // A key still down: wait for `HELD` to clear. Watching it rather than the release
        // also covers a focus loss, after which the release never comes.
        let mut enable = Some(enable);
        glib::timeout_add_local(HELD_CHECK, move || {
            if HELD.get() != 0 {
                return glib::ControlFlow::Continue;
            }
            if let Some(f) = enable.take() {
                f()
            }
            glib::ControlFlow::Break
        });
    });
}
/// The confirmation expires 5 s after the button is enabled again.
const CONFIRM_WINDOW: Duration = Duration::from_secs(5);
/// Whether an activation at `now` confirms: the button was enabled again at `at`, and armed
/// at `last`.
fn confirm_ok(at: Instant, last: Instant, now: Instant) -> bool {
    now.duration_since(last) >= CONFIRM_DELAY && now.duration_since(at) <= CONFIRM_WINDOW
}
/// State of a two-step button.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Confirm {
    Idle,
    /// Armed at this instant, greyed until `hold` enables it again.
    Greyed(Instant),
    /// Armed at `armed`, enabled again at `since`: the next activation confirms.
    Ready {
        armed: Instant,
        since: Instant,
    },
}
/// What an activation of a two-step button does.
#[derive(Debug, PartialEq)]
enum Step {
    /// First step: asks for confirmation.
    Arm,
    /// Greyed: GTK delivers nothing, so this is only a guard.
    Wait,
    /// Confirmed.
    Go,
}
/// Decision for an activation at `now`, with the new state.
fn confirm_step(state: Confirm, now: Instant) -> (Step, Confirm) {
    match state {
        Confirm::Ready { armed, since } if confirm_ok(since, armed, now) => {
            (Step::Go, Confirm::Idle)
        }
        Confirm::Greyed(_) => (Step::Wait, state),
        _ => (Step::Arm, Confirm::Greyed(now)),
    }
}
/// The button is enabled again at `now`: the window to confirm starts.
fn confirm_back(state: Confirm, now: Instant) -> Confirm {
    match state {
        Confirm::Greyed(armed) => Confirm::Ready { armed, since: now },
        other => other,
    }
}
/// Marker of a PC linked to the TPM copy of the master password.
fn linked_path() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join(".local/share/eadroma-vault/device-linked")
}
/// What « Dissocier ce PC » did.
#[derive(Debug, PartialEq)]
enum Unlink {
    /// `forget` refused or failed: the sealed copy and the marker stay.
    Kept,
    /// Sealed copy erased and marker gone.
    Unlinked,
    /// Sealed copy erased, but the marker could not be removed.
    MarkerLeft,
}
/// Outcome of an unlink from the helper's answer and, when it succeeded, the marker removal.
/// A marker already absent counts as removed.
fn unlink_outcome(forget_ok: bool, removed: std::io::Result<()>) -> Unlink {
    match removed {
        _ if !forget_ok => Unlink::Kept,
        Ok(()) => Unlink::Unlinked,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Unlink::Unlinked,
        Err(_) => Unlink::MarkerLeft,
    }
}
/// End of the unlink message in the open vault, then on the unlock screen.
const ASKED_NEXT_TIME: &str = "le mot de passe maître sera demandé au prochain lancement";
const ASKED_NOW: &str = "déverrouille avec ton mot de passe maître";
/// Message for an unlink outcome, `then` being what follows a success; it names the marker
/// path, never a secret.
fn unlink_message(outcome: &Unlink, linked: &Path, then: &str) -> String {
    match outcome {
        Unlink::Kept => "Dissociation annulée ou impossible · le PC reste associé".into(),
        Unlink::Unlinked => format!("PC dissocié · {then}"),
        Unlink::MarkerLeft => format!(
            "Clé révoquée · {then}. \
             Le fichier {} n’a pas pu être supprimé : supprime-le à la main.",
            linked.display()
        ),
    }
}
/// Unlock screen message when the sealed copy could not be opened.
fn open_error(failure: &device::Failure) -> &'static str {
    match failure {
        device::Failure::NoCopy => {
            "Empreinte indisponible : la clé de ce PC est introuvable.\n\
             Déverrouille avec ton mot de passe maître. \
             « Dissocier ce PC » retire l’ancienne association."
        }
        device::Failure::Other => "Authentification annulée ou clé indisponible",
    }
}
/// Unlinks this PC: `forget` runs the privileged helper and reports success. The marker is
/// removed only then, so a cancelled Polkit prompt leaves the PC linked.
fn forget_device(forget: impl FnOnce() -> bool, linked: &Path) -> Unlink {
    if forget() {
        unlink_outcome(true, std::fs::remove_file(linked))
    } else {
        Unlink::Kept
    }
}
/// Editor message for a refused entry: both secret fields were emptied before the check.
fn refused(e: &str) -> String {
    format!("{e} · champs mot de passe et clé 2FA vidés")
}
fn editor(panel: &gtk::Box, session: Session, index: Option<usize>) {
    clear(panel);
    let name = gtk::Entry::builder()
        .placeholder_text("Nom du compte")
        .build();
    let user = gtk::Entry::builder()
        .placeholder_text("Identifiant")
        .build();
    let pass = gtk::PasswordEntry::builder()
        .placeholder_text("Mot de passe · vide pour conserver")
        .show_peek_icon(true)
        .build();
    let seed = gtk::PasswordEntry::builder()
        .placeholder_text("Clé 2FA ou URI otpauth · facultatif")
        .build();
    let mut has_otp = false;
    let id = index.and_then(|i| {
        let s = session.borrow();
        let e = s.0.db.iter_all_entries().nth(i)?;
        name.set_text(e.get_title().unwrap_or(""));
        user.set_text(e.get_username().unwrap_or(""));
        has_otp = entry_otp(&e).is_some();
        Some(e.id())
    });
    panel.append(&name);
    panel.append(&user);
    panel.append(&pass);
    panel.append(&seed);
    let msg = label(EDITOR_HINT);
    panel.append(&msg);
    let p = panel.clone();
    let ses = session.clone();
    let (secret, key_field) = (pass.clone(), seed.clone());
    panel.append(&button("Enregistrer", move || {
        // Secret fields are read once then emptied, whatever happens next. GTK keeps its own
        // buffers: this shortens their exposure, it does not wipe them.
        let new_pass = Zeroizing::new(pass.text().to_string());
        let new_seed = Zeroizing::new(seed.text().to_string());
        pass.set_text("");
        seed.set_text("");
        if name.text().trim().is_empty() {
            msg.set_text(&refused("Nom requis"));
            return;
        }
        let uri = if new_seed.is_empty() {
            None
        } else {
            match seed_uri(&new_seed) {
                Ok(uri) => Some(uri),
                Err(e) => {
                    msg.set_text(&refused(e));
                    return;
                }
            }
        };
        let mut s = ses.borrow_mut();
        let (v, pw) = &mut *s;
        let key = id.unwrap_or_else(|| v.db.root_mut().add_entry().id());
        {
            let Some(mut e) = v.db.entry_mut(key) else {
                return;
            };
            e.set_unprotected("Title", name.text().as_str());
            e.set_unprotected("UserName", user.text().as_str());
            if !new_pass.is_empty() {
                e.set_protected("Password", new_pass.as_str());
            }
            if let Some(uri) = uri {
                e.set_protected("otp", uri);
            }
        }
        if v.save(pw).is_err() {
            clear(&p);
            p.append(&label(
                "Écriture refusée. Ferme et rouvre le coffre pour recharger le fichier.",
            ));
            return;
        }
        drop(s);
        list(&p, ses.clone(), true)
    }));
    let p = panel.clone();
    let ses = session.clone();
    panel.append(&button("Annuler", move || {
        secret.set_text("");
        key_field.set_text("");
        list(&p, ses.clone(), true)
    }));
    if let Some(key) = id.filter(|_| has_otp) {
        let p = panel.clone();
        let remove = gtk::Button::with_label("Retirer la 2FA");
        remove.add_css_class("danger");
        // Filled right above the button once armed. The empty line keeps the button apart from
        // the others, and in place under the pointer when the text appears.
        let warning = label("");
        panel.append(&warning);
        // Set by the first click, which only asks for confirmation.
        let armed = Rc::new(Cell::new(Confirm::Idle));
        // Back to the first step.
        let disarm: Rc<dyn Fn(&gtk::Button)> = {
            let (state, text) = (armed.clone(), warning.downgrade());
            Rc::new(move |b| {
                state.set(Confirm::Idle);
                b.set_label("Retirer la 2FA");
                if let Some(t) = text.upgrade() {
                    t.set_text("")
                }
            })
        };
        // Focus lost: a key held until it comes back may repeat there (X11), so it must find
        // nothing to confirm. Watching `remove` drops the handler with the button.
        if let Some(window) = panel.root().and_downcast::<gtk::Window>() {
            let (state, disarm) = (armed.clone(), disarm.clone());
            window.connect_closure(
                "notify::is-active",
                false,
                glib::closure_local!(
                    #[watch]
                    remove,
                    move |w: gtk::Window, _: glib::ParamSpec| {
                        if !w.is_active() && state.get() != Confirm::Idle {
                            disarm(remove)
                        }
                    }
                ),
            );
        } else {
            glib::g_warning!(
                "eadroma-vault",
                "editor without a window: the removal stays armed when the focus is lost"
            );
        }
        remove.connect_clicked(move |b| {
            let now = Instant::now();
            let (step, next) = confirm_step(armed.get(), now);
            armed.set(next);
            match step {
                Step::Go => {}
                Step::Wait => return,
                Step::Arm => {
                    b.set_label("Confirmer le retrait");
                    warning.set_text("La clé 2FA sera effacée du coffre, historique compris.");
                    let (button, state, disarm) = (b.downgrade(), armed.clone(), disarm.clone());
                    hold(b, move || {
                        let since = Instant::now();
                        state.set(confirm_back(state.get(), since));
                        // Not confirmed in time: back to the first step, without blocking GTK.
                        glib::timeout_add_local_once(CONFIRM_WINDOW, move || {
                            if matches!(state.get(), Confirm::Ready { since: s, .. } if s == since)
                                && let Some(b) = button.upgrade()
                            {
                                disarm(&b)
                            }
                        });
                    });
                    return;
                }
            }
            let mut s = session.borrow_mut();
            let (v, pw) = &mut *s;
            let Some(mut e) = v.db.entry_mut(key) else {
                return;
            };
            remove_otp(&mut e);
            if v.save(pw).is_err() {
                clear(&p);
                p.append(&label(
                    "Écriture refusée. Ferme et rouvre le coffre pour recharger le fichier.",
                ));
                return;
            }
            drop(s);
            list(&p, session.clone(), true)
        });
        panel.append(&remove);
    }
}
/// Prefix of the click message when the next code was given.
fn note(next: bool) -> &'static str {
    if next { "Code suivant · " } else { "" }
}
/// Shows the seconds left on each row through one timer for the whole list. The timer only
/// holds weak references and stops as soon as the list leaves the panel.
fn countdown(list: &gtk::ScrolledWindow, labels: Vec<(glib::WeakRef<gtk::Label>, u64)>) {
    if labels.is_empty() {
        return;
    }
    let tick = move || {
        let t = now();
        for (weak, step) in &labels {
            let Some(l) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let left = remaining(t, *step);
            l.set_text(&format!("{left} s"));
            if left < 5 {
                l.add_css_class("soon")
            } else {
                l.remove_css_class("soon")
            }
        }
        glib::ControlFlow::Continue
    };
    tick();
    let source = Rc::new(RefCell::new(None::<glib::SourceId>));
    let weak = list.downgrade();
    let owned = source.clone();
    let id = glib::timeout_add_seconds_local(1, move || {
        let Some(l) = weak.upgrade().filter(|l| l.parent().is_some()) else {
            // Returning Break removes the source: forget its id so it is not removed twice.
            owned.borrow_mut().take();
            return glib::ControlFlow::Break;
        };
        // Hidden panel: nothing to draw, but the timer keeps running for when it comes back.
        if !l.root().is_some_and(|w| w.is_visible()) || tick().is_continue() {
            return glib::ControlFlow::Continue;
        }
        owned.borrow_mut().take();
        glib::ControlFlow::Break
    });
    source.replace(Some(id));
    // `clear(panel)` unparents the list: stop the timer right away rather than at the next tick.
    list.connect_parent_notify(move |l| {
        if l.parent().is_none()
            && let Some(id) = source.borrow_mut().take()
        {
            id.remove()
        }
    });
}
fn list(panel: &gtk::Box, s: Session, two: bool) {
    clear(panel);
    let tabs = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for (title, mode) in [("Codes 2FA", true), ("Mots de passe", false)] {
        let p = panel.clone();
        let session = s.clone();
        let b = button(title, move || list(&p, session.clone(), mode));
        if mode == two {
            b.add_css_class("on")
        }
        tabs.append(&b);
    }
    let p = panel.clone();
    let ses = s.clone();
    tabs.append(&button("＋", move || editor(&p, ses.clone(), None)));
    panel.append(&tabs);
    let filter = gtk::SearchEntry::new();
    filter.set_placeholder_text(Some("Rechercher un compte"));
    panel.append(&filter);
    let rows = gtk::Box::new(gtk::Orientation::Vertical, 5);
    let sc = gtk::ScrolledWindow::builder()
        .child(&rows)
        .min_content_height(215)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    panel.append(&sc);
    let msg = label(if two {
        "Un clic pour copier le code · effacement après 15 s"
    } else {
        "Un clic pour copier · effacement après 15 s"
    });
    panel.append(&msg);
    let state = s.borrow();
    let db = &state.0.db;
    let bin = db.recycle_bin().map(|g| g.id());
    let mut items = vec![];
    // Countdown labels and their period, refreshed by a single timer below.
    let mut countdowns = vec![];
    let mut later = vec![];
    for (i, e) in db.iter_all_entries().enumerate() {
        if let Some(b) = bin {
            let mut g = Some(e.parent().id());
            let mut deleted = false;
            while let Some(group) = g {
                if group == b {
                    deleted = true;
                    break;
                }
                g = db.group(group).and_then(|v| v.parent().map(|p| p.id()))
            }
            if deleted {
                continue;
            }
        }
        let mut unsupported_row = false;
        let step = match entry_otp(&e) {
            None if two => continue,
            Some(Ok(t)) => Some(Ok(t.step())),
            Some(Err(_)) => Some(Err(())),
            None => None,
        };
        let title = format!(
            "{}   {}",
            e.get_title().unwrap_or("Sans titre"),
            e.get_username().unwrap_or("")
        );
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let session = s.clone();
        let message = msg.clone();
        let key = e.id();
        let b = button("", move || {
            let mut next = false;
            let value = {
                let st = session.borrow();
                let Some(ent) = st.0.db.entry(key) else {
                    return;
                };
                if two {
                    match entry_otp(&ent) {
                        Some(Ok(t)) => {
                            let (code, later) = code_at(&t, now());
                            next = later;
                            Some(code)
                        }
                        Some(Err(e)) => {
                            message.set_text(e);
                            return;
                        }
                        None => None,
                    }
                } else {
                    ent.get_password().map(str::to_string)
                }
            };
            let Some(v) = value.filter(|v| !v.is_empty()).map(Zeroizing::new) else {
                message.set_text("Secret absent ou format non pris en charge");
                return;
            };
            // Copied while the panel keeps keyboard focus: Wayland ignores a selection
            // set by a client without it.
            message.set_text(&format!("{}{}", note(next), copy_message(copy(&v))));
        });
        let text = label(&title);
        text.set_wrap(false);
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        // Takes the room left in the row, without widening the panel.
        text.set_max_width_chars(1);
        text.set_hexpand(true);
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        inner.append(&text);
        match step {
            Some(Ok(step)) if two => {
                let count = gtk::Label::new(None);
                count.add_css_class("countdown");
                inner.append(&count);
                countdowns.push((count.downgrade(), step));
            }
            Some(Err(())) if two => {
                unsupported_row = true;
                let unsupported = gtk::Label::new(Some("Format non pris en charge"));
                unsupported.add_css_class("unsupported");
                inner.append(&unsupported);
            }
            _ => {}
        }
        b.set_child(Some(&inner));
        b.set_hexpand(true);
        row.append(&b);
        let p = panel.clone();
        let ses = s.clone();
        row.append(&button("✎", move || editor(&p, ses.clone(), Some(i))));
        // Unreadable 2FA rows go after the valid codes, each group keeping its order.
        if unsupported_row {
            later.push(row.clone());
        } else {
            rows.append(&row);
        }
        items.push((title.to_lowercase(), row));
    }
    for row in &later {
        rows.append(row);
    }
    if items.is_empty() {
        msg.set_text("Aucune entrée · utilise ＋ pour en ajouter une")
    }
    countdown(&sc, countdowns);
    let linked = linked_path();
    if linked.exists() {
        let p = panel.clone();
        let ses = s.clone();
        let message = msg.clone();
        let unlink = button("Dissocier ce PC", move || {
            let outcome = forget_device(|| device::request("forget", None).is_ok(), &linked);
            let text = unlink_message(&outcome, &linked, ASKED_NEXT_TIME);
            if outcome == Unlink::Kept {
                message.set_text(&text);
            } else {
                // Rebuilt from the marker: without this button once it is gone. The unlock
                // screen, and its fingerprint button, only come back with a new process.
                list(&p, ses.clone(), two);
                p.append(&label(&text));
            }
        });
        // Single step: Polkit asks for the confirmation.
        hold(&unlink, || {});
        panel.append(&unlink);
    }
    filter.connect_search_changed(move |f| {
        let q = f.text().to_lowercase();
        for (t, r) in &items {
            r.set_visible(t.contains(&q))
        }
    });
}
fn start(app: &gtk::Application) {
    if let Some(w) = app.windows().first() {
        w.present();
        return;
    }
    let home = PathBuf::from(std::env::var_os("HOME").expect("HOME"));
    let path = home.join(".local/share/eadroma-vault/vault.kdbx");
    let src = std::env::var_os("EADROMA_VAULT_IMPORT").map(PathBuf::from);
    if let Some(dir) = path.parent()
        && std::fs::create_dir_all(dir).is_err()
    {
        app.quit();
        return;
    }
    let new = !path.exists() && src.is_none();
    let win = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Eadroma Vault")
        .decorated(false)
        .resizable(gtk4_layer_shell::is_supported())
        .build();
    if gtk4_layer_shell::is_supported() {
        win.init_layer_shell();
        win.set_namespace(Some("eadroma-vault"));
        win.set_layer(Layer::Overlay);
        win.set_anchor(Edge::Top, true);
        win.set_anchor(Edge::Right, true);
        win.set_anchor(Edge::Left, true);
        win.set_anchor(Edge::Bottom, true);
        win.set_exclusive_zone(-1);
        win.set_keyboard_mode(KeyboardMode::OnDemand);
    }
    let css = gtk::CssProvider::new();
    css.load_from_data(include_str!("glass.css"));
    gtk::style_context_add_provider_for_display(
        &gtk::prelude::WidgetExt::display(&win),
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let main = gtk::Box::new(gtk::Orientation::Vertical, 13);
    main.add_css_class("glass");
    main.set_width_request(PANEL_WIDTH);
    main.set_hexpand(false);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = label("VAULT");
    title.add_css_class("title");
    title.set_hexpand(true);
    bar.append(&title);
    let a = app.clone();
    let w = win.downgrade();
    bar.append(&button("Masquer", move || {
        if let Some(w) = w.upgrade() {
            hide(&w)
        }
    }));
    bar.append(&button("Verrouiller", move || a.quit()));
    main.append(&bar);
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 9);
    main.append(&panel);
    if gtk4_layer_shell::is_supported() {
        // A separate hit target behind the panel keeps clicks on its children intact.
        let overlay = gtk::Overlay::new();
        let outside = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let tap = gtk::GestureClick::new();
        tap.set_button(0);
        let weak = win.downgrade();
        tap.connect_released(move |_, _, _, _| {
            if let Some(window) = weak.upgrade() {
                hide(&window)
            }
        });
        outside.add_controller(tap);
        overlay.set_child(Some(&outside));
        main.set_halign(gtk::Align::End);
        main.set_valign(gtk::Align::Start);
        main.set_margin_top(42);
        main.set_margin_end(20);
        overlay.add_overlay(&main);
        win.set_child(Some(&overlay));
    } else {
        win.set_child(Some(&main));
        win.connect_is_active_notify(|w| {
            if !w.is_active() {
                hide(w)
            }
        });
    }
    let password = gtk::PasswordEntry::builder()
        .placeholder_text("Mot de passe maître")
        .build();
    let confirm = gtk::PasswordEntry::builder()
        .placeholder_text("Confirme le mot de passe")
        .build();
    let message = label(if new {
        "Crée ton coffre local · 14 caractères minimum"
    } else {
        "Déverrouille le coffre de cette session"
    });
    panel.append(&message);
    panel.append(&password);
    if new {
        panel.append(&confirm)
    }
    let link = gtk::CheckButton::with_label("Associer ce PC · TPM et empreinte");
    let linked = linked_path();
    let biometric = device::supported();
    if biometric {
        panel.append(&link)
    }
    let supplied = Rc::new(RefCell::new(None));
    let input = supplied.clone();
    let p = panel.clone();
    let field = password.clone();
    let confirm_enter = confirm.clone();
    let submit = button(
        if new {
            "Créer le coffre"
        } else {
            "Déverrouiller"
        },
        move || {
            let pw = input
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Zeroizing::new(field.text().to_string()));
            field.set_text("");
            let result = if new {
                if pw.chars().count() < 14 || **pw != *confirm.text() {
                    confirm.set_text("");
                    message.set_text("Vérifie la longueur et la confirmation");
                    return;
                }
                confirm.set_text("");
                Vault::create(path.clone(), &pw)
            } else {
                Vault::open(path.clone(), src.clone(), &pw)
            };
            match result {
                Ok(mut v) => {
                    let skipped = std::mem::take(&mut v.skipped);
                    let failed = biometric
                        && link.is_active()
                        && (device::request("seal", Some(&pw)).is_err()
                            || std::fs::write(&linked, b"linked").is_err());
                    let session = Rc::new(RefCell::new((v, pw)));
                    list(&p, session, true);
                    if failed {
                        p.append(&label("Association refusée ou TPM indisponible."))
                    }
                    // Titles only, never the secret.
                    if !skipped.is_empty() {
                        p.append(&skipped_notice(&skipped));
                    }
                }
                Err(e) => message.set_text(e),
            }
        },
    );
    submit.add_css_class("on");
    panel.append(&submit);
    if biometric && linked_path().exists() {
        let b = submit.clone();
        let note = label("");
        // Shown only when the sealed copy is missing.
        let unlink = gtk::Button::with_label("Dissocier ce PC");
        unlink.set_visible(false);
        let (n, u, field) = (note.clone(), unlink.clone(), password.clone());
        let fingerprint = gtk::Button::with_label("Déverrouiller avec mon empreinte");
        fingerprint.connect_clicked(move |f| match device::request("open", None) {
            Ok(value) => {
                supplied.replace(Some(value));
                b.emit_clicked()
            }
            Err(e) => {
                n.set_text(open_error(&e));
                if e == device::Failure::NoCopy {
                    // It cannot work any more: the master password is the way in.
                    f.set_visible(false);
                    field.grab_focus();
                    u.set_visible(true);
                    hold(&u, || {});
                }
            }
        });
        let n = note.clone();
        unlink.connect_clicked(move |b| {
            // Same path as in the open vault: Polkit asks for the confirmation.
            let linked = linked_path();
            let outcome = forget_device(|| device::request("forget", None).is_ok(), &linked);
            n.set_text(&unlink_message(&outcome, &linked, ASKED_NOW));
            if outcome != Unlink::Kept {
                b.set_visible(false);
            }
        });
        panel.prepend(&fingerprint);
        panel.append(&note);
        panel.append(&unlink);
    }
    let b = submit.clone();
    password.connect_activate(move |_| b.emit_clicked());
    confirm_enter.connect_activate(move |_| submit.emit_clicked());
    // Last action: key, click, pointer motion over the panel, or showing and hiding it.
    // Boot times; an unreadable clock keeps the previous value and the check below quits.
    // Last action (boot time) and whether the panel has been shown since.
    let idle = Rc::new(Cell::new((
        now_boottime().unwrap_or_default(),
        win.is_visible(),
    )));
    let limits = idle_limits();
    let touch: Rc<dyn Fn()> = {
        let (idle, a, w) = (idle.clone(), app.downgrade(), win.downgrade());
        Rc::new(move || {
            let (Some(app), Some(win)) = (a.upgrade(), w.upgrade()) else {
                return;
            };
            let (last, shown) = idle.get();
            match now_boottime().map(|now| (now, on_action(last, now, shown, limits))) {
                Some((now, Touch::Reset)) => idle.set((now, win.is_visible())),
                // Expired, or no clock (fails closed): same exit as Verrouiller.
                _ => app.quit(),
            }
        })
    };
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let t = touch.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        HELD.set(held_after(HELD.get(), key, true));
        t();
        glib::Propagation::Proceed
    });
    keys.connect_key_released(|_, key, _, _| HELD.set(held_after(HELD.get(), key, false)));
    // A modifier alone (Shift, Ctrl…) only changes the modifier state.
    let t = touch.clone();
    keys.connect_modifiers(move |_, _| {
        t();
        glib::Propagation::Proceed
    });
    win.add_controller(keys);
    let ctrl = gtk::EventControllerKey::new();
    let a = win.downgrade();
    ctrl.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape
            && let Some(w) = a.upgrade()
        {
            hide(&w)
        }
        glib::Propagation::Proceed
    });
    win.add_controller(ctrl);
    let click = gtk::GestureClick::new();
    click.set_button(0);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let t = touch.clone();
    click.connect_pressed(move |_, _, _, _| t());
    win.add_controller(click);
    // The layer-shell window covers the screen: only motion over the panel counts.
    let motion = gtk::EventControllerMotion::new();
    let t = touch.clone();
    motion.connect_motion(move |_, _, _| t());
    main.add_controller(motion);
    // Focus lost with a key down, in both modes: its release goes to another window. Not a
    // focus controller: it would also fire when a greyed button loses the focus.
    win.connect_is_active_notify(|w| {
        if !w.is_active() {
            HELD.set(0);
        }
    });
    // Showing the panel again (relaunch, `present()`) is an action too.
    win.connect_visible_notify(move |w| {
        // Hidden with a key down: its release goes to another window.
        if !w.is_visible() {
            HELD.set(0);
        }
        touch()
    });
    // A single check for the whole process; quitting goes through `a.quit()` like Verrouiller.
    let a = app.downgrade();
    let w = win.downgrade();
    glib::timeout_add_seconds_local(IDLE_CHECK_SECS, move || {
        let (Some(app), Some(_)) = (a.upgrade(), w.upgrade()) else {
            return glib::ControlFlow::Break;
        };
        // `shown` follows the panel: every show or hide goes through `touch`.
        // Fails closed: without a clock, the session cannot be timed and quits.
        let (last, shown) = idle.get();
        let done = now_boottime().is_none_or(|now| expired(last, now, shown, limits));
        if done {
            app.quit();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
    win.present();
    password.grab_focus();
}
fn main() {
    unsafe {
        libc::umask(0o077);
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
    let app = gtk::Application::builder()
        .application_id("io.github.eadroma.Vault")
        .build();
    app.connect_activate(start);
    if std::env::var_os("EADROMA_OMARCHY").is_some() {
        let a = app.downgrade();
        // One probe at a time, off the GTK loop: a stuck shell no longer freezes the panel.
        let running = Rc::new(Cell::new(false));
        glib::timeout_add_seconds_local(1, move || {
            if running.replace(true) {
                return glib::ControlFlow::Continue;
            }
            let (a, running) = (a.clone(), running.clone());
            glib::spawn_future_local(async move {
                let is_locked = gio::spawn_blocking(|| {
                    Command::new("/usr/bin/timeout")
                        // -k 1: SIGKILL a probe that ignores SIGTERM, so `running` is released.
                        .args(["-k", "1", "2", "/usr/bin/omarchy-shell", "lock", "isLocked"])
                        .stdin(Stdio::null())
                        .stderr(Stdio::null())
                        .output()
                        .is_ok_and(|o| o.status.success() && locked(&o.stdout))
                })
                .await
                .unwrap_or(false);
                running.set(false);
                if is_locked && let Some(app) = a.upgrade() {
                    app.quit()
                }
            });
            glib::ControlFlow::Continue
        });
    }
    let lock = gtk::gio::SimpleAction::new("lock", None);
    let a = app.clone();
    lock.connect_activate(move |_, _| a.quit());
    app.add_action(&lock);
    app.run();
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skipped_notice_is_bounded() {
        assert_eq!(
            skipped_head(1),
            "1 entrée 2FA ignorée : format non pris en charge"
        );
        assert_eq!(
            skipped_head(40),
            "40 entrées 2FA ignorées : format non pris en charge"
        );
        assert_eq!(skipped_details(&["Compte fictif".into()]), "Compte fictif");
        let many: Vec<String> = (1..=40).map(|i| format!("Compte {i}")).collect();
        let text = skipped_details(&many);
        assert_eq!(text.lines().count(), 5 + 1);
        assert!(text.starts_with("Compte 1\n") && text.contains("\nCompte 5\n"));
        assert!(!text.contains("Compte 6\n"));
        assert!(text.ends_with("\net 35 autres"));
        assert!(skipped_details(&many[..6]).ends_with("\net 1 autre"));
        let long = format!("{}\nsuite", "é".repeat(100));
        assert_eq!(skipped_details(&[long]), format!("{}…", "é".repeat(40)));
    }
    #[test]
    fn held_enter_does_not_confirm() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        // Enter pressed at 0 and held 3 s, one repeat every 30 ms.
        let (step, mut state) = confirm_step(Confirm::Idle, at(0));
        assert_eq!(step, Step::Arm);
        // `hold` keeps the button greyed while the key is down: even a repeat that would
        // reach it changes nothing.
        for ms in (30..3000).step_by(30) {
            let (step, next) = confirm_step(state, at(ms));
            assert_eq!(step, Step::Wait, "{ms} ms");
            state = next;
        }
        assert_eq!(state, Confirm::Greyed(at(0)));
        // Released at 3000: enabled again, and the next press confirms.
        let state = confirm_back(state, at(3000));
        assert_eq!(confirm_step(state, at(3050)), (Step::Go, Confirm::Idle));
    }
    #[test]
    fn an_enabled_button_confirms_on_the_first_activation() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let (_, greyed) = confirm_step(Confirm::Idle, at(0));
        // Enter released at once: enabled after the greyed second.
        let ready = confirm_back(greyed, at(1000));
        assert_eq!(confirm_step(ready, at(1000)).0, Step::Go);
        assert_eq!(confirm_step(ready, at(1200)).0, Step::Go);
        // The 5 s window starts when the button is enabled again.
        assert_eq!(confirm_step(ready, at(6000)).0, Step::Go);
        assert_eq!(
            confirm_step(ready, at(6001)),
            (Step::Arm, Confirm::Greyed(at(6001)))
        );
        // Only a greyed state becomes ready.
        assert_eq!(confirm_back(Confirm::Idle, at(1000)), Confirm::Idle);
        assert_eq!(confirm_back(ready, at(2000)), ready);
    }
    #[test]
    fn enter_held_past_the_window_neither_confirms_nor_rearms() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let (_, mut state) = confirm_step(Confirm::Idle, at(0));
        // Held 6 s: the window only starts once the button is enabled again.
        for ms in (30..=6000).step_by(30) {
            let (step, next) = confirm_step(state, at(ms));
            assert_eq!(step, Step::Wait, "{ms} ms");
            state = next;
        }
        assert_eq!(state, Confirm::Greyed(at(0)));
        let ready = confirm_back(state, at(6000));
        assert_eq!(confirm_step(ready, at(11_000)).0, Step::Go);
    }
    #[test]
    fn mouse_clicks_at_one_and_a_half_then_two_point_six_seconds() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        // First click at 0 arms; nothing held, so the button is enabled at 1 s.
        let (_, greyed) = confirm_step(Confirm::Idle, at(0));
        let ready = confirm_back(greyed, at(1000));
        // The first click on the enabled button confirms.
        let (step, state) = confirm_step(ready, at(1500));
        assert_eq!((step, state), (Step::Go, Confirm::Idle));
        // Another click, on a button back to its first step, only arms again.
        assert_eq!(confirm_step(state, at(2600)).0, Step::Arm);
    }
    #[test]
    fn held_keys_follow_presses_and_releases() {
        let held = held_after(0, gdk::Key::Return, true);
        let held = held_after(held, gdk::Key::Return, true);
        let held = held_after(held, gdk::Key::space, true);
        assert_ne!(held_after(held, gdk::Key::Return, false), 0);
        let held = held_after(held, gdk::Key::Return, false);
        assert_eq!(held_after(held, gdk::Key::space, false), 0);
        assert_eq!(held_after(0, gdk::Key::Tab, true), 0);
        assert_eq!(held_after(held, gdk::Key::Tab, false), held);
    }
    #[test]
    fn key_held_through_a_focus_loss_only_arms_again() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let (_, greyed) = confirm_step(Confirm::Idle, at(0));
        assert_eq!(greyed, Confirm::Greyed(at(0)));
        // Focus lost at 0.5 s: disarmed, and enabling the button at 1 s does not arm it.
        let state = confirm_back(Confirm::Idle, at(1000));
        // Focus back at 2 s, key still down: its first repeat arms, the others wait.
        let (step, mut state) = confirm_step(state, at(2600));
        assert_eq!(step, Step::Arm);
        for ms in (2640..9000).step_by(40) {
            let (step, next) = confirm_step(state, at(ms));
            assert_eq!(step, Step::Wait);
            state = next;
        }
    }
    #[test]
    fn releasing_return_keeps_keypad_enter_held() {
        let kp = held_after(0, gdk::Key::KP_Enter, true);
        assert_eq!(kp, activation_bit(gdk::Key::KP_Enter));
        assert_eq!(held_after(kp, gdk::Key::Return, false), kp);
        let both = held_after(kp, gdk::Key::Return, true);
        assert_eq!(held_after(both, gdk::Key::Return, false), kp);
        assert_eq!(held_after(kp, gdk::Key::KP_Enter, false), 0);
    }
    #[test]
    fn keypad_enter_and_return_have_their_own_bits() {
        let (kp, enter) = (
            activation_bit(gdk::Key::KP_Enter),
            activation_bit(gdk::Key::Return),
        );
        assert_ne!(kp, 0);
        assert_ne!(enter, 0);
        assert_eq!(kp & enter, 0);
    }
    #[test]
    fn only_enter_and_space_are_activation_keys() {
        assert_ne!(activation_bit(gdk::Key::Return), 0);
        assert_ne!(activation_bit(gdk::Key::KP_Enter), 0);
        assert_ne!(activation_bit(gdk::Key::space), 0);
        assert_eq!(activation_bit(gdk::Key::Tab), 0);
        assert_eq!(activation_bit(gdk::Key::Escape), 0);
    }
    #[test]
    fn removal_needs_a_late_enough_confirmation() {
        let at = Instant::now();
        let after = |ms| at + Duration::from_millis(ms);
        // Less than 1 s: refused (double click).
        assert!(!confirm_ok(at, at, after(0)));
        assert!(!confirm_ok(at, at, after(999)));
        // Between 1 and 5 s: accepted.
        assert!(confirm_ok(at, at, after(1000)));
        assert!(confirm_ok(at, at, after(3000)));
        assert!(confirm_ok(at, at, after(5000)));
        // More than 5 s: refused.
        assert!(!confirm_ok(at, at, after(5001)));
        // Held Enter: each repeat restarts the quiet second.
        assert!(!confirm_ok(at, after(1500), after(2000)));
        assert!(confirm_ok(at, after(1500), after(2500)));
    }
    #[test]
    fn idle_limits_at_the_bounds() {
        let limits = (IDLE_VISIBLE, IDLE_HIDDEN);
        let t = Duration::from_secs(1_000);
        let at = |m: u64, s: u64| t + Duration::from_secs(m * 60 + s);
        assert!(!expired(t, at(4, 59), true, limits));
        assert!(expired(t, at(5, 0), true, limits));
        assert!(!expired(t, at(1, 59), false, limits));
        assert!(expired(t, at(2, 0), false, limits));
        // A clock that goes backwards never expires.
        assert!(!expired(at(1, 0), t, false, limits));
    }
    #[test]
    fn waking_up_after_the_limit_expires() {
        // CLOCK_BOOTTIME keeps counting during suspend: the wake-up shows as a jump forward.
        let limits = (IDLE_VISIBLE, IDLE_HIDDEN);
        let before = now_boottime().unwrap();
        let woken = before + Duration::from_secs(8 * 3600);
        assert!(expired(before, woken, true, limits));
        assert!(expired(before, woken, false, limits));
        assert!(!expired(before, now_boottime().unwrap(), true, limits));
    }
    #[test]
    fn an_action_after_the_limit_quits() {
        let limits = (IDLE_VISIBLE, IDLE_HIDDEN);
        let t = Duration::from_secs(1_000);
        let at = |m: u64, s: u64| t + Duration::from_secs(m * 60 + s);
        // Before the limit: the clock restarts.
        assert_eq!(on_action(t, at(4, 59), true, limits), Touch::Reset);
        assert_eq!(on_action(t, at(1, 59), false, limits), Touch::Reset);
        // After it, e.g. a key or a relaunch right after waking up: closed, not revived.
        assert_eq!(on_action(t, at(5, 0), true, limits), Touch::Quit);
        assert_eq!(on_action(t, at(2, 0), false, limits), Touch::Quit);
        assert_eq!(on_action(t, at(8 * 60, 0), false, limits), Touch::Quit);
    }
    #[test]
    fn only_an_exact_true_is_locked() {
        assert!(locked(b"true\n"));
        assert!(locked(b"true"));
        for out in [
            &b"false"[..],
            b"false\n",
            b"",
            b"TRUE",
            b" true",
            b"true\n\n",
            b"truex",
        ] {
            assert!(!locked(out), "{out:?}");
        }
    }
    #[test]
    fn forget_keeps_the_marker_when_the_helper_fails() {
        // Stand-ins for the privileged helper: never pkexec, Polkit or the TPM.
        fn run(bin: &'static str) -> impl FnOnce() -> bool {
            move || Command::new(bin).status().is_ok_and(|s| s.success())
        }
        let home = tempfile::tempdir().unwrap();
        let linked = home.path().join(".local/share/eadroma-vault/device-linked");
        std::fs::create_dir_all(linked.parent().unwrap()).unwrap();
        std::fs::write(&linked, b"linked").unwrap();
        // Cancelled or failed: the PC stays linked.
        assert_eq!(forget_device(run("/usr/bin/false"), &linked), Unlink::Kept);
        let missing = run("/nonexistent/eadroma-unseal");
        assert_eq!(forget_device(missing, &linked), Unlink::Kept);
        assert!(linked.exists());
        // Success: the marker goes.
        assert_eq!(
            forget_device(run("/usr/bin/true"), &linked),
            Unlink::Unlinked
        );
        assert!(!linked.exists());
        // Nothing left to remove: still unlinked.
        assert_eq!(
            forget_device(run("/usr/bin/true"), &linked),
            Unlink::Unlinked
        );
    }
    #[test]
    fn missing_sealed_copy_names_the_cause_and_the_way_out() {
        let text = open_error(&device::Failure::NoCopy);
        assert!(text.contains("la clé de ce PC est introuvable"));
        assert!(text.contains("mot de passe maître") && text.contains("« Dissocier ce PC »"));
        // Cancelled or unusable key: nothing says the copy is gone.
        assert!(!open_error(&device::Failure::Other).contains("Dissocier"));
    }
    #[test]
    fn unlink_outcome_three_cases() {
        use std::io::{Error, ErrorKind};
        let denied = || Err(Error::from(ErrorKind::PermissionDenied));
        assert_eq!(unlink_outcome(false, Ok(())), Unlink::Kept);
        assert_eq!(unlink_outcome(false, denied()), Unlink::Kept);
        assert_eq!(unlink_outcome(true, Ok(())), Unlink::Unlinked);
        let gone = Err(Error::from(ErrorKind::NotFound));
        assert_eq!(unlink_outcome(true, gone), Unlink::Unlinked);
        assert_eq!(unlink_outcome(true, denied()), Unlink::MarkerLeft);
        let linked = Path::new("/home/test/.local/share/eadroma-vault/device-linked");
        let left = unlink_message(&Unlink::MarkerLeft, linked, ASKED_NEXT_TIME);
        assert!(left.contains("Clé révoquée") && left.contains(&*linked.to_string_lossy()));
        assert!(unlink_message(&Unlink::Kept, linked, ASKED_NOW).contains("reste associé"));
        // The unlock screen already shows the field: nothing there is about the next launch.
        for (outcome, start) in [
            (Unlink::Unlinked, "PC dissocié · "),
            (Unlink::MarkerLeft, "Clé révoquée · "),
        ] {
            let now = unlink_message(&outcome, linked, ASKED_NOW);
            assert!(now.starts_with(&format!("{start}déverrouille avec ton mot de passe maître")));
            assert!(!now.contains("prochain lancement"));
            let later = unlink_message(&outcome, linked, ASKED_NEXT_TIME);
            assert!(later.contains("prochain lancement"));
        }
    }
    #[test]
    fn forget_leaves_the_marker_in_a_read_only_folder() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".local/share/eadroma-vault");
        std::fs::create_dir_all(&dir).unwrap();
        let linked = dir.join("device-linked");
        std::fs::write(&linked, b"linked").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let helper = || {
            Command::new("/usr/bin/true")
                .status()
                .is_ok_and(|s| s.success())
        };
        let outcome = forget_device(helper, &linked);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Root (the CI container) ignores the folder permissions and removes the marker.
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            assert_eq!(outcome, Unlink::Unlinked);
        } else {
            assert_eq!(outcome, Unlink::MarkerLeft);
            assert!(linked.exists());
        }
        // A removal that fails for root too: the marker is a folder.
        let _ = std::fs::remove_file(&linked);
        std::fs::create_dir(&linked).unwrap();
        assert_eq!(forget_device(helper, &linked), Unlink::MarkerLeft);
        assert!(linked.exists());
    }
    #[test]
    fn refused_entry_says_the_secret_fields_were_emptied() {
        for cause in ["Nom requis", "Clé TOTP invalide"] {
            let text = refused(cause);
            assert!(text.starts_with(cause));
            assert!(text.contains("mot de passe") && text.ends_with("vidés"));
        }
    }
    #[test]
    fn copied_only_when_the_copy_worked() {
        assert_eq!(
            copy_message(true),
            "Copié · disponible pendant 15 s maximum"
        );
        assert_eq!(copy_message(false), "Copie impossible");
        assert_eq!(
            format!("{}{}", note(true), copy_message(true)),
            "Code suivant · Copié · disponible pendant 15 s maximum"
        );
    }
}
