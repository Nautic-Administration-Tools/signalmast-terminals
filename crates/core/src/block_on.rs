//! Waits for a native file dialog on a thread of its own.
use std::{future::Future, task};

struct Unpark(std::thread::Thread);
impl task::Wake for Unpark {
    fn wake(self: std::sync::Arc<Self>) {
        self.0.unpark()
    }
}
/// Never call this on the window thread.
pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let waker = std::sync::Arc::new(Unpark(std::thread::current())).into();
    let mut cx = task::Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut cx) {
            task::Poll::Ready(v) => return v,
            task::Poll::Pending => std::thread::park(),
        }
    }
}

#[test]
fn waits_for_a_future_from_another_thread() {
    let (tx, rx) = std::sync::mpsc::channel::<u8>();
    let mut started = false;
    let answer = block_on(std::future::poll_fn(move |cx| {
        if !started {
            started = true;
            let (waker, tx) = (cx.waker().clone(), tx.clone());
            std::thread::spawn(move || {
                tx.send(7).unwrap();
                waker.wake()
            });
        }
        match rx.try_recv() {
            Ok(n) => task::Poll::Ready(n),
            Err(_) => task::Poll::Pending,
        }
    }));
    assert_eq!(answer, 7);
}
