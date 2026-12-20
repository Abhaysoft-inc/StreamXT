//! Background jobs whose result the UI picks up on a later frame.

use std::future::Future;

/// A background job whose result the UI picks up on a later frame.
pub(crate) struct Task<T> {
    pub(crate) rx: std::sync::mpsc::Receiver<T>,
}

impl<T: Send + 'static> Task<T> {
    pub(crate) fn spawn(
        rt: &tokio::runtime::Runtime,
        ctx: &egui::Context,
        fut: impl Future<Output = T> + Send + 'static,
    ) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        rt.spawn(async move {
            let _ = tx.send(fut.await);
            ctx.request_repaint();
        });
        Self { rx }
    }

    pub(crate) fn poll(slot: &mut Option<Self>) -> Option<T> {
        let value = slot.as_ref()?.rx.try_recv().ok()?;
        *slot = None;
        Some(value)
    }
}
