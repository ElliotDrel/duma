//! Throwaway benchmark. Never committed. Unauthenticated calls only.
use std::time::{Duration, Instant};
const URL: &str = "https://lppvkjxiuixbljckwyfg.supabase.co/functions/v1/polish";
fn client(ping: bool, idle: Option<u64>) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(35));
    if ping {
        b = b
            .http2_keep_alive_interval(Duration::from_secs(30))
            .http2_keep_alive_timeout(Duration::from_secs(5))
            .http2_keep_alive_while_idle(true);
    }
    if let Some(s) = idle {
        b = b.pool_idle_timeout(Duration::from_secs(s));
    }
    b.build().unwrap()
}
async fn hit(c: &reqwest::Client) -> f64 {
    let t = Instant::now();
    let r = c.post(URL).send().await.unwrap();
    assert_eq!(r.status(), 401);
    r.bytes().await.unwrap();
    t.elapsed().as_secs_f64() * 1000.0
}
fn show(name: &str, mut v: Vec<f64>) {
    v.sort_by(f64::total_cmp);
    let q = |p: f64| v[(p * v.len() as f64).ceil() as usize - 1];
    println!(
        "{name:<28} n {} median {:.0} p95 {:.0}",
        v.len(),
        q(0.5),
        q(0.95)
    );
}
#[tokio::main]
async fn main() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .ok();
    let n: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let (mut cold, mut warmed, mut hot) = (vec![], vec![], vec![]);
    for _ in 0..n {
        cold.push(hit(&client(false, None)).await);
        let c = client(false, None);
        let w = c.clone();
        tokio::spawn(async move {
            let _ = w.request(reqwest::Method::OPTIONS, URL).send().await;
        });
        tokio::time::sleep(Duration::from_millis(604)).await;
        warmed.push(hit(&c).await);
        hot.push(hit(&c).await);
    }
    show("cold connection", cold);
    show("opened 604 ms earlier", warmed);
    show("already open", hot);
    if std::env::args().nth(2).is_some() {
        let mut set = tokio::task::JoinSet::new();
        for (ping, idle) in [
            (false, 85),
            (false, 100),
            (false, 200),
            (false, 300),
            (false, 420),
            (false, 540),
            (true, 100),
            (true, 300),
            (true, 540),
        ] {
            set.spawn(async move {
                let c = client(ping, Some(3600));
                hit(&c).await;
                tokio::time::sleep(Duration::from_secs(idle)).await;
                (ping, idle, hit(&c).await)
            });
        }
        while let Some(r) = set.join_next().await {
            let (p, i, ms) = r.unwrap();
            println!("idle {i}s ping {p}: {ms:.0} ms");
        }
    }
}
