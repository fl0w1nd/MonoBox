use std::net::IpAddr;

use lifecycle::service_settings::SettingsStore;
use lifecycle::wininet::{AUTOCONFIG_URL, FLAGS, PROXY, SERVER};
use netdev::Interface;
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::IpHelper::{ConvertInterfaceIndexToLuid, ConvertInterfaceLuidToGuid, GetIpInterfaceEntry, MIB_IPINTERFACE_ROW};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::NetworkManagement::WiFi::{
    WLAN_INTF_OPCODE, WlanCloseHandle, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface, wlan_intf_opcode_channel_number, wlan_intf_opcode_rssi,
};
use windows_sys::Win32::Networking::WinSock::{ADDRESS_FAMILY, AF_INET, AF_INET6};
use windows_sys::core::GUID;

use super::{Dns, LinkInfo, SystemProxy, servers};
use crate::system_proxy::WinInetStore;

const PROXY_TYPE_AUTO_PROXY_URL: u32 = 4;
const PROXY_TYPE_AUTO_DETECT: u32 = 8;
const WLAN_API_VERSION: u32 = 2;

fn metric(index: u32) -> u32 {
    let of = |family: ADDRESS_FAMILY| {
        let mut row = MIB_IPINTERFACE_ROW { Family: family, InterfaceIndex: index, ..Default::default() };
        // SAFETY: `row` is an initialized row keyed by family and interface index.
        (unsafe { GetIpInterfaceEntry(&mut row) } == ERROR_SUCCESS).then_some(row.Metric)
    };
    of(AF_INET).or_else(|| of(AF_INET6)).unwrap_or(u32::MAX)
}

pub(super) fn primary(candidates: Vec<&Interface>) -> Option<&Interface> {
    candidates.into_iter().min_by_key(|interface| metric(interface.index))
}

pub(super) fn name(interface: &Interface) -> String {
    interface.friendly_name.clone().unwrap_or_else(|| interface.name.clone())
}

pub(super) fn label(interface: &Interface) -> String {
    name(interface)
}

fn guid(index: u32) -> Option<GUID> {
    let mut luid = NET_LUID_LH::default();
    let mut guid = GUID::default();
    // SAFETY: both output pointers are live for the calls.
    let converted = unsafe { ConvertInterfaceIndexToLuid(index, &mut luid) == ERROR_SUCCESS && ConvertInterfaceLuidToGuid(&luid, &mut guid) == ERROR_SUCCESS };
    converted.then_some(guid)
}

struct Wlan(HANDLE);

impl Wlan {
    fn open() -> Option<Self> {
        let (mut version, mut handle) = (0, std::ptr::null_mut());
        // SAFETY: both output pointers are live for the call.
        (unsafe { WlanOpenHandle(WLAN_API_VERSION, std::ptr::null(), &mut version, &mut handle) } == ERROR_SUCCESS).then_some(Self(handle))
    }

    fn query(&self, interface: &GUID, opcode: WLAN_INTF_OPCODE) -> Option<i32> {
        let (mut size, mut data) = (0, std::ptr::null_mut());
        // SAFETY: the handle is open, and the returned allocation is read within `size` and freed once.
        unsafe {
            if WlanQueryInterface(self.0, interface, opcode, std::ptr::null(), &mut size, &mut data, std::ptr::null_mut()) != ERROR_SUCCESS {
                return None;
            }
            let value = (size as usize >= size_of::<i32>()).then(|| data.cast::<i32>().read_unaligned());
            WlanFreeMemory(data);
            value
        }
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        // SAFETY: the handle came from WlanOpenHandle and is closed once.
        unsafe { WlanCloseHandle(self.0, std::ptr::null()) };
    }
}

pub(super) fn link(interface: &Interface) -> Option<LinkInfo> {
    let wifi = || {
        let (wlan, guid) = (Wlan::open()?, guid(interface.index)?);
        let channel = wlan.query(&guid, wlan_intf_opcode_channel_number)? as u32;
        Some(LinkInfo::Wifi { band: None, channel, rssi: wlan.query(&guid, wlan_intf_opcode_rssi)? })
    };
    wifi().or_else(|| interface.transmit_speed.filter(|bits| *bits > 0).map(LinkInfo::Speed))
}

pub(super) fn system_proxy() -> SystemProxy {
    let settings = match WinInetStore.read("", "") {
        Ok(settings) => settings.unwrap_or_default(),
        Err(error) => return SystemProxy::Unreadable(error.to_string()),
    };
    let flags = settings.get(FLAGS).and_then(|v| v.as_u64()).unwrap_or_default() as u32;
    let text = |key: &str| settings.get(key).and_then(|v| v.as_str()).unwrap_or_default();
    if flags & PROXY_TYPE_AUTO_PROXY_URL != 0 && !text(AUTOCONFIG_URL).is_empty() {
        return SystemProxy::Pac(text(AUTOCONFIG_URL).to_owned());
    }
    let servers = if flags & PROXY != 0 { servers(super::parse_wininet_servers(text(SERVER))) } else { Vec::new() };
    if !servers.is_empty() {
        SystemProxy::Servers(servers)
    } else if flags & PROXY_TYPE_AUTO_DETECT != 0 {
        SystemProxy::AutoDetect
    } else {
        SystemProxy::Off
    }
}

pub(super) fn dns(exit: Option<&Interface>, uplink: Option<&Interface>) -> Dns {
    let servers = |interface: Option<&Interface>| -> Vec<IpAddr> {
        interface.map(|i| i.dns_servers.iter().filter(|ip| !deprecated_site_local(ip)).copied().collect()).unwrap_or_default()
    };
    let uplink = servers(uplink);
    let system = Some(servers(exit)).filter(|servers| !servers.is_empty()).unwrap_or_else(|| uplink.clone());
    Dns { system, uplink }
}

// Windows reports fec0:0:0:ffff::1 to ::3 on interfaces without an IPv6 DNS server.
fn deprecated_site_local(address: &IpAddr) -> bool {
    matches!(address, IpAddr::V6(ip) if ip.segments()[0] & 0xffc0 == 0xfec0)
}
