use mdns_sd::{ScopedIp, ServiceDaemon, ServiceEvent};
use std::{
    sync::{
        Arc,
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread,
};

const RFB_SERVICE: &str = "_rfb._tcp.local.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredMac {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
}

#[derive(Debug)]
pub enum DiscoveryEvent {
    Resolved(DiscoveredMac),
    Removed(String),
    Error(String),
}

pub fn spawn_discovery<F>(notify: F) -> Receiver<DiscoveryEvent>
where
    F: Fn() + Send + Sync + 'static,
{
    let (sender, receiver) = mpsc::sync_channel(32);
    let notify = Arc::new(notify);
    thread::Builder::new()
        .name("ivnc-mac-discovery".into())
        .spawn(move || discover(sender, notify))
        .expect("failed to start Mac discovery thread");
    receiver
}

fn discover(sender: SyncSender<DiscoveryEvent>, notify: Arc<dyn Fn() + Send + Sync>) {
    let daemon = match ServiceDaemon::new() {
        Ok(daemon) => daemon,
        Err(error) => {
            publish(
                &sender,
                DiscoveryEvent::Error(format!("Discovery unavailable: {error}")),
                &notify,
            );
            return;
        }
    };
    let events = match daemon.browse(RFB_SERVICE) {
        Ok(events) => events,
        Err(error) => {
            publish(
                &sender,
                DiscoveryEvent::Error(format!("Cannot browse for Macs: {error}")),
                &notify,
            );
            let _ = daemon.shutdown();
            return;
        }
    };

    while let Ok(event) = events.recv() {
        let event = match event {
            ServiceEvent::ServiceResolved(service) if service.is_valid() => {
                select_service_host(service.get_hostname(), service.get_addresses().iter()).map(
                    |host| {
                        DiscoveryEvent::Resolved(DiscoveredMac {
                            id: service.get_fullname().to_owned(),
                            name: service_name(service.get_fullname()),
                            host,
                            port: service.get_port(),
                        })
                    },
                )
            }
            ServiceEvent::ServiceRemoved(_, fullname) => Some(DiscoveryEvent::Removed(fullname)),
            _ => None,
        };
        if let Some(event) = event
            && !publish(&sender, event, &notify)
        {
            break;
        }
    }
    let _ = daemon.stop_browse(RFB_SERVICE);
    let _ = daemon.shutdown();
}

fn publish(
    sender: &SyncSender<DiscoveryEvent>,
    event: DiscoveryEvent,
    notify: &Arc<dyn Fn() + Send + Sync>,
) -> bool {
    match sender.try_send(event) {
        Ok(()) => {
            notify();
            true
        }
        Err(TrySendError::Full(_)) => true,
        Err(TrySendError::Disconnected(_)) => false,
    }
}

fn service_name(fullname: &str) -> String {
    fullname
        .strip_suffix(RFB_SERVICE)
        .unwrap_or(fullname)
        .trim_end_matches('.')
        .replace("\\032", " ")
}

fn select_service_host<'a>(
    hostname: &str,
    addresses: impl Iterator<Item = &'a ScopedIp>,
) -> Option<String> {
    let mut candidates: Vec<_> = addresses
        .filter_map(|address| {
            address_priority(address).map(|priority| (priority, address.to_string()))
        })
        .collect();
    let hostname = hostname.trim_end_matches('.');
    if !hostname.is_empty() {
        candidates.push((3, hostname.to_owned()));
    }
    candidates.sort_unstable();
    candidates.into_iter().next().map(|(_, host)| host)
}

fn address_priority(address: &ScopedIp) -> Option<u8> {
    match address {
        ScopedIp::V4(scoped) => {
            let address = *scoped.addr();
            if address.is_unspecified()
                || address.is_loopback()
                || address.is_multicast()
                || address.is_broadcast()
                || address.is_documentation()
            {
                None
            } else if address.is_link_local() {
                Some(4)
            } else if address.is_private() {
                Some(0)
            } else {
                Some(1)
            }
        }
        ScopedIp::V6(scoped) => {
            let address = *scoped.addr();
            if address.is_unspecified() || address.is_loopback() || address.is_multicast() {
                None
            } else if address.is_unicast_link_local() {
                Some(5)
            } else {
                Some(2)
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    #[test]
    fn screen_sharing_service_name_is_human_readable() {
        assert_eq!(
            service_name("Studio\\032Mac._rfb._tcp.local."),
            "Studio Mac"
        );
    }

    #[test]
    fn discovery_prefers_usable_private_ipv4_over_link_local() {
        let addresses = [
            ScopedIp::from(IpAddr::V4(Ipv4Addr::new(169, 254, 1, 9))),
            ScopedIp::from(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 40))),
            ScopedIp::from(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 12))),
        ];
        assert_eq!(
            select_service_host("mac-mini.local.", addresses.iter()).as_deref(),
            Some("10.0.0.12")
        );
    }

    #[test]
    fn discovery_uses_hostname_before_unscoped_link_local_fallback() {
        let addresses = [ScopedIp::from(IpAddr::V4(Ipv4Addr::new(169, 254, 20, 8)))];
        assert_eq!(
            select_service_host("mac-mini.local.", addresses.iter()).as_deref(),
            Some("mac-mini.local")
        );
    }

    #[test]
    fn discovery_supports_routable_ipv6_and_ignores_unusable_addresses() {
        let addresses = [
            ScopedIp::from(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
            ScopedIp::from(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            ScopedIp::from(IpAddr::V6("fd12:3456::20".parse::<Ipv6Addr>().unwrap())),
        ];
        assert_eq!(
            select_service_host("mac-mini.local.", addresses.iter()).as_deref(),
            Some("fd12:3456::20")
        );
    }

    #[test]
    fn discovery_address_choice_is_stable_across_input_order() {
        let forward = [
            ScopedIp::from(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50))),
            ScopedIp::from(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))),
        ];
        let reverse = [forward[1].clone(), forward[0].clone()];
        assert_eq!(
            select_service_host("mac.local.", forward.iter()),
            select_service_host("mac.local.", reverse.iter())
        );
        assert_eq!(
            select_service_host("mac.local.", forward.iter()).as_deref(),
            Some("192.168.1.20")
        );
    }
}
