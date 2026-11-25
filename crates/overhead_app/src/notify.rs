//! OS notifications and the dock badge.
//!
//! [`Rules`] decides *when* (pure, tested): events only count while the
//! window isn't active, and a burst within [`DEBOUNCE`] collapses into one
//! notice. [`notice_for`] decides *what* it says. [`Notifier`] is the
//! platform side: on macOS, `UNUserNotificationCenter` when running as the
//! app bundle (clicks come back through [`clicks`]), else `osascript`
//! (no click-through). Elsewhere it does nothing yet.

use std::time::{Duration, Instant};

use crate::model::{Board, SessionId, Status, SwarmId, Target};

/// Events this close together become one notice.
pub const DEBOUNCE: Duration = Duration::from_millis(1500);

/// Something worth telling the human about.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A branch newly needs input (its turn ended, an approval, a question).
    NeedsInput(Target),
    /// A loop finished (completed, stopped, hit a limit…).
    LoopFinished(SwarmId),
}

/// When to notify: collects events while the window is inactive and lets
/// them out as one batch once a burst has settled.
#[derive(Default)]
pub struct Rules {
    pending: Vec<Event>,
    since: Option<Instant>,
}

impl Rules {
    /// Record events. Ignored while the window is active: the human is
    /// already looking.
    pub fn push(&mut self, events: impl IntoIterator<Item = Event>, active: bool, now: Instant) {
        if active {
            return;
        }
        for event in events {
            if !self.pending.contains(&event) {
                self.pending.push(event);
                self.since.get_or_insert(now);
            }
        }
    }

    /// The window came forward: whatever was pending has been seen.
    pub fn activated(&mut self) {
        self.pending.clear();
        self.since = None;
    }

    /// When the pending batch is due, if there is one.
    pub fn due_at(&self) -> Option<Instant> {
        self.since.map(|t| t + DEBOUNCE)
    }

    /// The batch, once [`DEBOUNCE`] has passed since its first event.
    pub fn take_due(&mut self, now: Instant) -> Option<Vec<Event>> {
        if self.due_at().is_some_and(|due| now >= due) {
            self.since = None;
            Some(std::mem::take(&mut self.pending))
        } else {
            None
        }
    }
}

/// What a notification says, and the branch a click lands on.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub target: Option<Target>,
}

/// Words for a batch. Events about things since removed are dropped.
pub fn notice_for(board: &Board, events: &[Event]) -> Option<Notice> {
    let live: Vec<&Event> = events
        .iter()
        .filter(|e| match e {
            Event::NeedsInput(t) => board.node(t).is_some_and(|n| n.status.needs_input()),
            Event::LoopFinished(s) => board.swarm(*s).is_some(),
        })
        .collect();
    let target = live.iter().find_map(|e| match e {
        Event::NeedsInput(t) => Some(t.clone()),
        Event::LoopFinished(_) => None,
    });
    match live.as_slice() {
        [] => None,
        [Event::NeedsInput(t)] => {
            let node = board.node(t)?;
            let (session, branch) = board.describe(t)?;
            let what = if node.permission.is_some() {
                "wants approval"
            } else if node.question.is_some() {
                "has a question"
            } else if node.status == Status::Blocked {
                "is blocked"
            } else {
                "needs input"
            };
            Some(Notice {
                title: session,
                body: match branch {
                    Some(branch) => format!("{branch} {what}"),
                    None => format!("The agent {what}"),
                },
                target,
            })
        }
        [Event::LoopFinished(s)] => {
            let swarm = board.swarm(*s)?;
            let how = swarm
                .run
                .as_ref()
                .map(|r| match &r.state {
                    crate::loops::RunState::Finished(reason) => reason.label(),
                    _ => "finished".into(),
                })
                .unwrap_or_else(|| "finished".into());
            Some(Notice {
                title: swarm.name.clone(),
                body: format!("Loop {how}"),
                target,
            })
        }
        many => {
            let waiting = many
                .iter()
                .filter(|e| matches!(e, Event::NeedsInput(_)))
                .count();
            let loops = many.len() - waiting;
            let mut parts = Vec::new();
            if waiting > 0 {
                parts.push(format!(
                    "{waiting} {} need you",
                    if waiting == 1 { "agent" } else { "agents" }
                ));
            }
            if loops > 0 {
                parts.push(format!(
                    "{loops} {} finished",
                    if loops == 1 { "loop" } else { "loops" }
                ));
            }
            Some(Notice {
                title: "overhead".into(),
                body: parts.join(" · "),
                target,
            })
        }
    }
}

/// A target as a notification identifier (so a click can find it again).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn target_id(target: &Target) -> String {
    format!("overhead.{}.{}", target.session.0, target.node.0)
}

pub fn parse_target_id(id: &str) -> Option<Target> {
    let mut parts = id.strip_prefix("overhead.")?.split('.');
    let session = SessionId(parts.next()?.parse().ok()?);
    let node = crate::model::NodeId(parts.next()?.parse().ok()?);
    // Anything after is the per-notice serial.
    Some(Target { session, node })
}

/// The platform side.
pub trait Notifier {
    /// The dock/taskbar badge: the number of branches needing input (0 clears).
    fn badge(&self, count: usize);
    fn notify(&self, notice: &Notice);
}

/// This platform's notifier.
pub fn system() -> Box<dyn Notifier> {
    #[cfg(target_os = "macos")]
    {
        Box::new(mac::MacNotifier::new())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Box::new(Silent)
    }
}

/// Clicked notifications' targets. Taken once (by the workspace).
pub fn clicks() -> Option<futures::channel::mpsc::UnboundedReceiver<Target>> {
    CLICKS.lock().unwrap().1.take()
}

type Clicks = (
    futures::channel::mpsc::UnboundedSender<Target>,
    Option<futures::channel::mpsc::UnboundedReceiver<Target>>,
);

static CLICKS: std::sync::LazyLock<std::sync::Mutex<Clicks>> = std::sync::LazyLock::new(|| {
    let (tx, rx) = futures::channel::mpsc::unbounded();
    std::sync::Mutex::new((tx, Some(rx)))
});

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn clicked(id: &str) {
    if let Some(target) = parse_target_id(id) {
        let _ = CLICKS.lock().unwrap().0.unbounded_send(target);
    }
}

#[cfg(not(target_os = "macos"))]
struct Silent;

#[cfg(not(target_os = "macos"))]
impl Notifier for Silent {
    fn badge(&self, _: usize) {}
    fn notify(&self, _: &Notice) {}
}

#[cfg(target_os = "macos")]
mod mac {
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::NSApplication;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };

    use super::{Notice, Notifier};

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; no Drop.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "OverheadNotificationDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                handler: &block2::DynBlock<dyn Fn()>,
            ) {
                let id = response.notification().request().identifier();
                super::clicked(&id.to_string());
                handler.call(());
            }

            // Shown even if we happen to be frontmost (we only send when the
            // window isn't key).
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                handler.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound,));
            }
        }
    );

    pub struct MacNotifier {
        /// `UNUserNotificationCenter` works only inside an app bundle (it
        /// throws without a bundle identifier), so `cargo run` uses osascript.
        center: Option<Retained<UNUserNotificationCenter>>,
        /// The user allowed our notifications. macOS refuses ad-hoc-signed
        /// bundles outright ("Notifications are not allowed for this
        /// application"), so until this is set, osascript it is.
        allowed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl MacNotifier {
        pub fn new() -> Self {
            let allowed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let bundled = NSBundle::mainBundle().bundleIdentifier().is_some();
            let center = bundled.then(|| {
                let center = UNUserNotificationCenter::currentNotificationCenter();
                if let Some(mtm) = MainThreadMarker::new() {
                    let delegate: Retained<Delegate> =
                        unsafe { msg_send![Delegate::alloc(mtm), init] };
                    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
                    // The center holds its delegate weakly: keep ours for good.
                    std::mem::forget(delegate);
                }
                let granted_flag = allowed.clone();
                let done = RcBlock::new(move |granted: Bool, error: *mut NSError| {
                    granted_flag.store(granted.as_bool(), std::sync::atomic::Ordering::Relaxed);
                    if std::env::var_os("OVERHEAD_DEBUG_NOTIFY").is_some() {
                        // SAFETY: the error, if any, is valid for this call.
                        let error = unsafe { error.as_ref() }.map(|e| e.to_string());
                        eprintln!("[notify] authorized: {} {error:?}", granted.as_bool());
                    }
                });
                center.requestAuthorizationWithOptions_completionHandler(
                    UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                    &done,
                );
                center
            });
            Self { center, allowed }
        }
    }

    impl Notifier for MacNotifier {
        fn badge(&self, count: usize) {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
            NSApplication::sharedApplication(mtm)
                .dockTile()
                .setBadgeLabel(label.as_deref());
        }

        fn notify(&self, notice: &Notice) {
            let allowed = self.allowed.load(std::sync::atomic::Ordering::Relaxed);
            match self.center.as_ref().filter(|_| allowed) {
                Some(center) => {
                    let content = UNMutableNotificationContent::new();
                    content.setTitle(&NSString::from_str(&notice.title));
                    content.setBody(&NSString::from_str(&notice.body));
                    // A fresh id per notice (a click carries it back); unique
                    // so a later notice about the same branch still shows.
                    let id = match &notice.target {
                        Some(t) => super::target_id(t),
                        None => "overhead.none".into(),
                    };
                    let id = format!("{id}.{}", next_serial());
                    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
                        &NSString::from_str(&id),
                        &content,
                        None,
                    );
                    let sent = RcBlock::new(|error: *mut NSError| {
                        if std::env::var_os("OVERHEAD_DEBUG_NOTIFY").is_some() {
                            // SAFETY: the error, if any, is valid for this call.
                            if let Some(e) = unsafe { error.as_ref() } {
                                eprintln!("[notify] not delivered: {e}");
                            }
                        }
                    });
                    center.addNotificationRequest_withCompletionHandler(&request, Some(&sent));
                }
                None => {
                    // No bundle, or not allowed: Script Editor's notifications
                    // (no click-through).
                    let script = format!(
                        "display notification {} with title {}",
                        applescript_string(&notice.body),
                        applescript_string(&notice.title)
                    );
                    std::thread::spawn(move || {
                        let out = std::process::Command::new("osascript")
                            .args(["-e", &script])
                            .output();
                        if std::env::var_os("OVERHEAD_DEBUG_NOTIFY").is_some() {
                            eprintln!("[notify] osascript: {out:?}");
                        }
                    });
                }
            }
        }
    }

    fn next_serial() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        SERIAL.fetch_add(1, Ordering::Relaxed)
    }

    fn applescript_string(text: &str) -> String {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentUpdate, Placement};

    #[test]
    fn events_wait_for_the_burst_to_settle() {
        let t0 = Instant::now();
        let a = Target {
            session: SessionId(1),
            node: crate::model::NodeId(0),
        };
        let mut rules = Rules::default();
        rules.push([Event::NeedsInput(a.clone())], false, t0);
        rules.push(
            [
                Event::NeedsInput(a.clone()),
                Event::LoopFinished(SwarmId(1)),
            ],
            false,
            t0 + Duration::from_millis(500),
        );
        assert_eq!(rules.take_due(t0 + Duration::from_millis(1000)), None);
        // Debounced from the first event; duplicates counted once.
        assert_eq!(
            rules.take_due(t0 + DEBOUNCE),
            Some(vec![Event::NeedsInput(a), Event::LoopFinished(SwarmId(1))])
        );
        assert_eq!(rules.take_due(t0 + DEBOUNCE * 2), None);
    }

    #[test]
    fn nothing_is_sent_while_the_window_is_active() {
        let t0 = Instant::now();
        let mut rules = Rules::default();
        rules.push([Event::LoopFinished(SwarmId(1))], true, t0);
        assert_eq!(rules.due_at(), None);
        // Pending, then the human comes back before it's due: dropped.
        rules.push([Event::LoopFinished(SwarmId(1))], false, t0);
        rules.activated();
        assert_eq!(rules.take_due(t0 + DEBOUNCE), None);
    }

    #[test]
    fn notices_name_the_branch_or_count_them() {
        let mut board = Board::default();
        let a = board.create_agent_session(Placement::default(), "Fix the build", "m");
        let b = board.create_agent_session(Placement::default(), "Write docs", "m");
        for t in [&a, &b] {
            board.apply(AgentUpdate::SetStatus {
                target: t.clone(),
                status: Status::Waiting,
            });
        }
        let one = notice_for(&board, &[Event::NeedsInput(a.clone())]).unwrap();
        assert_eq!(one.body, "The agent needs input");
        assert_eq!(one.target, Some(a.clone()));
        let two = notice_for(
            &board,
            &[Event::NeedsInput(a.clone()), Event::NeedsInput(b)],
        )
        .unwrap();
        assert_eq!(two.body, "2 agents need you");
        assert_eq!(two.target, Some(a.clone()));
        // Resolved before it was due: nothing to say.
        board.apply(AgentUpdate::SetStatus {
            target: a.clone(),
            status: Status::Running,
        });
        assert_eq!(notice_for(&board, &[Event::NeedsInput(a)]), None);
    }

    #[test]
    fn notification_ids_round_trip() {
        let t = Target {
            session: SessionId(7),
            node: crate::model::NodeId(3),
        };
        assert_eq!(parse_target_id(&target_id(&t)), Some(t.clone()));
        // A click carries the per-notice serial too.
        assert_eq!(parse_target_id(&format!("{}.12", target_id(&t))), Some(t));
        assert_eq!(parse_target_id("overhead.none.4"), None);
    }
}
