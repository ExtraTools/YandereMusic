//! Наблюдение за маршрутом работает только пока идёт очередь. Windows сама
//! сообщает о смене интерфейса. Запросов к внешнему узлу для проверки сети нет.
use super::queue::{self, Network};
use std::net::Ipv4Addr;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use windows_sys::Win32::NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp};
use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

fn route() -> Network {
    let mut index = 0;
    // Только запрос к системной таблице маршрутов, пакет на этот адрес не отправляется.
    if unsafe { GetBestInterface(u32::from_ne_bytes([1, 1, 1, 1]), &mut index) } != 0 {
        return Network::Offline;
    }
    let mut size = 16u32 << 10;
    for _ in 0..3 {
        if size > 4 << 20 { break; }
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let mut adapter: *mut IP_ADAPTER_ADDRESSES_LH = buffer.as_mut_ptr().cast();
        // Связный список и адреса принадлежат buffer до конца итерации.
        unsafe {
            let code = GetAdaptersAddresses(AF_INET.into(), GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                null(), adapter, &mut size);
            if code == windows_sys::Win32::Foundation::ERROR_BUFFER_OVERFLOW { continue; }
            if code != 0 { break; }
            while let Some(a) = adapter.as_ref() {
                if a.Anonymous1.Anonymous.IfIndex == index && a.OperStatus == IfOperStatusUp && a.IfType == IF_TYPE_IEEE80211 {
                    let mut addr = a.FirstUnicastAddress;
                    while let Some(u) = addr.as_ref() {
                        let socket = u.Address.lpSockaddr.cast::<SOCKADDR_IN>();
                        if u.Address.iSockaddrLength as usize >= size_of::<SOCKADDR_IN>() && !socket.is_null() && (*socket).sin_family == AF_INET {
                            let ip = Ipv4Addr::from((*socket).sin_addr.S_un.S_addr.to_ne_bytes());
                            if !ip.is_link_local() && !ip.is_unspecified() { return Network::Wifi(ip.into()); }
                        }
                        addr = u.Next;
                    }
                }
                adapter = a.Next;
            }
        }
        break;
    }
    Network::Online
}

static WATCH: Mutex<Option<(u64, usize)>> = Mutex::new(None);

unsafe extern "system" fn changed(id: *const std::ffi::c_void, _: *const MIB_IPFORWARD_ROW2, _: MIB_NOTIFICATION_TYPE) {
    queue::network(id as u64, route());
}

pub fn monitor_download(job: u64, start: bool) -> bool {
    if !start {
        let watch = WATCH.lock().unwrap().take_if(|(id, _)| *id == job);
        if let Some((_, handle)) = watch {
            unsafe { CancelMibChangeNotify2(handle as _); }
        }
        return true;
    }
    let mut handle = null_mut();
    let status = unsafe { NotifyRouteChange2(AF_INET, Some(changed), job as _, 0, &mut handle) };
    if status != 0 { return false; }
    *WATCH.lock().unwrap() = Some((job, handle as usize));
    queue::network(job, route());
    true
}
