//! Input for automation: a control-only scrcpy server (`video=false`) per automated device. It
//! starts on the first action and stops after an idle period, when the device goes away, or when
//! the server dies (the next action starts a new one).
//!
//! Without video the server injects raw screen coordinates, the same space as the accessibility
//! bounds. A mirror session's server expects coordinates in its scaled video space, and may target
//! a virtual display, which is why automation doesn't reuse it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::AppHandle;
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::error::{AppError, Result};
use crate::runtime::mirror_session::{self, ControlChannel};
use crate::runtime::server_link::{self, ServerLink};
use crate::services::automation::action::Step;
use crate::services::scrcpy_server;

const IDLE: Duration = Duration::from_secs(300);

struct Link {
    id: u64,
    control: ControlChannel,
    used: Arc<Mutex<Instant>>,
    stop: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
pub struct InputLinks {
    next_id: AtomicU64,
    links: Mutex<HashMap<String, Link>>,
}

impl InputLinks {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Link>> {
        self.links
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Send `steps` in order, waiting each step's delay first.
    pub async fn perform(
        self: &Arc<Self>,
        app: &AppHandle,
        serial: &str,
        steps: Vec<Step>,
    ) -> Result<()> {
        let control = self.channel(app, serial).await?;
        for step in steps {
            if step.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(u64::from(step.delay_ms))).await;
            }
            control.send(step.message).map_err(|_| {
                AppError::CommandFailed("The input link to the phone closed".into())
            })?;
        }
        Ok(())
    }

    async fn channel(self: &Arc<Self>, app: &AppHandle, serial: &str) -> Result<ControlChannel> {
        if let Some(link) = self.lock().get(serial) {
            *link.used.lock().unwrap_or_else(|p| p.into_inner()) = Instant::now();
            return Ok(link.control.clone());
        }

        let server = server_link::resolve(app)?;
        let scid = scrcpy_server::scid();
        let ServerLink {
            mut child,
            streams,
            teardown,
        } = server_link::open(
            app,
            &server,
            serial,
            &scid,
            scrcpy_server::control_args(&scid),
            1,
        )
        .await?;
        let Some(stream) = streams.into_iter().next() else {
            let _ = child.kill().await;
            teardown.run().await;
            return Err(AppError::CommandFailed(
                "The scrcpy server did not connect".into(),
            ));
        };

        let control = mirror_session::spawn_control(stream);
        let used = Arc::new(Mutex::new(Instant::now()));
        let (stop_tx, mut stop_rx) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.lock().insert(
            serial.to_string(),
            Link {
                id,
                control: control.clone(),
                used: Arc::clone(&used),
                stop: Some(stop_tx),
            },
        );

        let links = Arc::clone(self);
        let serial = serial.to_string();
        tauri::async_runtime::spawn(async move {
            loop {
                let idle_at = *used.lock().unwrap_or_else(|p| p.into_inner()) + IDLE;
                tokio::select! {
                    _ = child.wait() => break,
                    _ = &mut stop_rx => break,
                    _ = tokio::time::sleep_until(idle_at) => {
                        if *used.lock().unwrap_or_else(|p| p.into_inner()) + IDLE <= Instant::now() {
                            break;
                        }
                    }
                }
            }
            let _ = child.kill().await;
            teardown.run().await;
            let mut map = links.lock();
            if map.get(&serial).is_some_and(|link| link.id == id) {
                map.remove(&serial);
            }
        });
        Ok(control)
    }

    /// Stop the links of devices that are no longer connected.
    pub fn retain(&self, connected: &[&str]) {
        let mut map = self.lock();
        for (_, mut link) in map.extract_if(|serial, _| !connected.contains(&serial.as_str())) {
            if let Some(stop) = link.stop.take() {
                let _ = stop.send(());
            }
        }
    }
}
