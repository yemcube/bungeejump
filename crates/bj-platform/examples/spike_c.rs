//! Spike C (M1): how fast does an expectation see a UI change: UIA property-changed events vs
//! polling? Target: Calculator's display ("Display is N"), changed by an injected digit key.
//!
//! Each trial: arm, inject one digit, then poll the display's Name every 1 ms on this thread while
//! a property-changed handler (subscribed once) records when UIA delivers the event. Reported:
//! the event's latency, the 1 ms poll's latency (close to the true change time), and what the
//! executor's 25 ms poll would see (the 1 ms time rounded up to the next 25 ms tick, on average).
//!
//!   cargo run --release -p bj-platform --example spike_c -- [trials]

use bj_platform::Platform;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uiautomation::events::{CustomPropertyChangedEventHandler, UIPropertyChangedEventHandler};
use uiautomation::types::{Handle, TreeScope, UIProperty};
use uiautomation::variants::Variant;
use uiautomation::{UIAutomation, UIElement};

struct OnName(Arc<Mutex<Option<Instant>>>);

impl CustomPropertyChangedEventHandler for OnName {
    fn handle(&self, _sender: &UIElement, _property: UIProperty, _new_value: Variant) -> uiautomation::Result<()> {
        let mut g = self.0.lock().unwrap();
        if g.is_none() {
            *g = Some(Instant::now());
        }
        Ok(())
    }
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn main() -> anyhow::Result<()> {
    let trials: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(20);
    let mut p = bj_platform::win::WinPlatform::new()?;
    let w = p.windows()?.into_iter().find(|w| w.title == "Calculator").ok_or_else(|| anyhow::anyhow!("open Calculator first"))?;
    p.activate(&w)?;
    let auto = UIAutomation::new().map_err(|e| anyhow::anyhow!("{e}"))?;
    let root = auto.element_from_handle(Handle::from(w.handle)).map_err(|e| anyhow::anyhow!("{e}"))?;
    let cond = auto.create_property_condition(UIProperty::AutomationId, Variant::from("CalculatorResults"), None).map_err(|e| anyhow::anyhow!("{e}"))?;
    let display = root.find_first(TreeScope::Subtree, &cond).map_err(|e| anyhow::anyhow!("display: {e}"))?;
    let seen = Arc::new(Mutex::new(None));
    let handler = UIPropertyChangedEventHandler::from(OnName(seen.clone()));
    let t_sub = Instant::now();
    auto.add_property_changed_event_handler(&display, TreeScope::Element, None, &handler, &[UIProperty::Name])
        .map_err(|e| anyhow::anyhow!("subscribe: {e}"))?;
    let sub_ms = t_sub.elapsed().as_secs_f64() * 1e3;
    p.inject_keys("esc")?;
    std::thread::sleep(Duration::from_millis(300));

    let (mut ev, mut poll1, mut poll25, mut read_cost) = (vec![], vec![], vec![], vec![]);
    let mut missed = 0;
    for i in 0..trials {
        let before = display.get_name().unwrap_or_default();
        *seen.lock().unwrap() = None;
        let digit = ((i % 9) + 1).to_string();
        let t0 = Instant::now();
        p.inject_keys(&digit)?;
        let mut t_poll = None;
        while t0.elapsed() < Duration::from_millis(1500) {
            let r0 = Instant::now();
            let now = display.get_name().unwrap_or_default();
            read_cost.push(r0.elapsed().as_secs_f64() * 1e3);
            if now != before {
                t_poll = Some(t0.elapsed());
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        // Give the event a moment to arrive if it is slower than the poll.
        let te = Instant::now();
        while seen.lock().unwrap().is_none() && te.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let t_ev = seen.lock().unwrap().map(|t| t.duration_since(t0));
        match (t_poll, t_ev) {
            (Some(pl), Some(e)) => {
                let pl_ms = pl.as_secs_f64() * 1e3;
                let e_ms = e.as_secs_f64() * 1e3;
                // Executor polls every 25 ms from the moment the step returns: on average the change is
                // noticed at the next tick after it happens.
                let tick = (pl_ms / 25.0).ceil() * 25.0;
                println!("trial {i:2}: event {e_ms:6.1} ms   poll(1 ms) {pl_ms:6.1} ms   poll(25 ms) {tick:5.0} ms");
                ev.push(e_ms);
                poll1.push(pl_ms);
                poll25.push(tick);
            }
            _ => {
                missed += 1;
                println!("trial {i:2}: change or event missing (poll {t_poll:?}, event {t_ev:?})");
            }
        }
        p.inject_keys("esc")?;
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = auto.remove_property_changed_event_handler(&display, &handler);
    println!(
        "\nsubscribe {sub_ms:.1} ms | event p50 {:.1} p95 {:.1} | poll(1 ms) p50 {:.1} p95 {:.1} | poll(25 ms) p50 {:.0} p95 {:.0} | one Name read p50 {:.2} ms | missed {missed}/{trials}",
        pct(&mut ev, 0.5), pct(&mut ev, 0.95), pct(&mut poll1, 0.5), pct(&mut poll1, 0.95),
        pct(&mut poll25, 0.5), pct(&mut poll25, 0.95), pct(&mut read_cost, 0.5)
    );
    Ok(())
}
