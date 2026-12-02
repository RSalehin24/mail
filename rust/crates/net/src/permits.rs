//! How many connections one listener serves at once, in total and per client network.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Limits of one listener (docs/plan/03-PROTOCOLS.md section 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionLimits {
    /// Connections at once.
    pub total: usize,
    /// Connections at once from one client.
    pub per_client: usize,
}

impl Default for ConnectionLimits {
    fn default() -> Self {
        Self {
            total: 10,
            per_client: 5,
        }
    }
}

#[derive(Debug, Default)]
struct Counts {
    total: usize,
    clients: HashMap<IpAddr, usize>,
}

/// Connection slots of one listener.
#[derive(Debug)]
pub struct Permits {
    limits: ConnectionLimits,
    counts: Mutex<Counts>,
}

impl Permits {
    /// Slots for `limits`.
    #[must_use]
    pub fn new(limits: ConnectionLimits) -> Arc<Self> {
        Arc::new(Self {
            limits,
            counts: Mutex::default(),
        })
    }

    /// A slot for a connection from `peer`, held until the permit is dropped.
    #[must_use]
    pub fn acquire(self: &Arc<Self>, peer: IpAddr) -> Option<Permit> {
        let client = client_of(peer);
        let mut counts = self.counts();
        let held = counts.clients.get(&client).copied().unwrap_or(0);
        if counts.total >= self.limits.total || held >= self.limits.per_client {
            return None;
        }
        counts.total += 1;
        counts.clients.insert(client, held + 1);
        Some(Permit {
            permits: Arc::clone(self),
            client,
        })
    }

    fn release(&self, client: IpAddr) {
        let mut counts = self.counts();
        counts.total = counts.total.saturating_sub(1);
        match counts.clients.get_mut(&client) {
            Some(held) if *held > 1 => *held -= 1,
            _ => {
                counts.clients.remove(&client);
            }
        }
    }

    fn counts(&self) -> MutexGuard<'_, Counts> {
        // Every update leaves the counts consistent, so a poisoned lock is still usable.
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One held slot; dropping it frees the slot.
#[derive(Debug)]
pub struct Permit {
    permits: Arc<Permits>,
    client: IpAddr,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.permits.release(self.client);
    }
}

/// One IPv4 address, or one IPv6 /64: a single IPv6 host can use any address in its /64.
pub(crate) fn client_of(peer: IpAddr) -> IpAddr {
    match peer.to_canonical() {
        IpAddr::V6(address) => {
            let [a, b, c, d, ..] = address.segments();
            IpAddr::V6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0))
        }
        address @ IpAddr::V4(_) => address,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(text: &str) -> IpAddr {
        text.parse().expect("address")
    }

    fn permits() -> Arc<Permits> {
        Permits::new(ConnectionLimits {
            total: 3,
            per_client: 2,
        })
    }

    #[test]
    fn limits_hold_per_client_and_in_total_and_slots_come_back() {
        let permits = permits();
        let first = permits.acquire(address("192.0.2.1")).expect("first");
        let _second = permits.acquire(address("192.0.2.1")).expect("second");
        assert!(permits.acquire(address("192.0.2.1")).is_none());
        let _third = permits.acquire(address("192.0.2.2")).expect("third");
        assert!(permits.acquire(address("192.0.2.3")).is_none());
        drop(first);
        assert!(permits.acquire(address("192.0.2.3")).is_some());
    }

    #[test]
    fn one_ipv6_network_and_a_mapped_ipv4_address_count_as_one_client() {
        let permits = permits();
        let _a = permits.acquire(address("2001:db8:1:2::1")).expect("a");
        let _b = permits.acquire(address("2001:db8:1:2:ffff::9")).expect("b");
        assert!(permits.acquire(address("2001:db8:1:2::3")).is_none());
        let permits = self::permits();
        let _c = permits.acquire(address("192.0.2.1")).expect("c");
        let _d = permits.acquire(address("::ffff:192.0.2.1")).expect("d");
        assert!(permits.acquire(address("192.0.2.1")).is_none());
    }

    #[test]
    fn released_clients_are_forgotten() {
        let permits = permits();
        drop(permits.acquire(address("192.0.2.1")));
        assert!(permits.counts().clients.is_empty());
    }
}
