use super::account_route::RouteStatus;
use std::{mem::size_of, ptr};
use supermooo_core::AppResult;
use windows_sys::Win32::{
    Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, GetLastError},
    NetworkManagement::Rras::{
        RASCONNSTATUSW, RASCONNW, RASCS_Connected, RASENTRYNAMEW, RasEnumConnectionsW,
        RasEnumEntriesW, RasGetConnectStatusW,
    },
    System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_HANDLE,
        SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
        SERVICE_STATUS_PROCESS, SERVICE_STOPPED,
    },
};

pub(super) fn windows_vpn_names() -> AppResult<Vec<String>> {
    let item_size = size_of::<RASENTRYNAMEW>();
    let mut entries = vec![RASENTRYNAMEW {
        dwSize: item_size as u32,
        ..Default::default()
    }];
    for _ in 0..3 {
        let mut bytes = u32::try_from(entries.len() * item_size)?;
        let mut count = 0;
        let result = unsafe {
            RasEnumEntriesW(
                ptr::null(),
                ptr::null(),
                entries.as_mut_ptr(),
                &mut bytes,
                &mut count,
            )
        };
        if result == 603 {
            if bytes > 16_777_216 {
                return Err("Danh sách VPN Windows vượt giới hạn.".into());
            }
            entries = vec![
                RASENTRYNAMEW {
                    dwSize: item_size as u32,
                    ..Default::default()
                };
                (bytes as usize).div_ceil(item_size)
            ];
            continue;
        }
        if result != 0 {
            return Err(format!("Không đọc được danh sách VPN Windows (mã {result}).").into());
        }
        if count as usize > entries.len() {
            return Err("Windows trả danh sách VPN không hợp lệ.".into());
        }
        let mut names = entries[..count as usize]
            .iter()
            .map(|entry| {
                let name = entry.szEntryName;
                let end = name
                    .iter()
                    .position(|character| *character == 0)
                    .unwrap_or(name.len());
                String::from_utf16_lossy(&name[..end])
            })
            .collect::<Vec<_>>();
        names.sort_by_key(|name| name.to_lowercase());
        names.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
        return Ok(names);
    }
    Err("Danh sách VPN Windows thay đổi liên tục; thử lại sau.".into())
}

pub(super) fn windows_vpn_status(name: &str) -> AppResult<RouteStatus> {
    let item_size = size_of::<RASCONNW>();
    let mut entries = vec![RASCONNW {
        dwSize: item_size as u32,
        ..Default::default()
    }];
    for _ in 0..3 {
        let mut bytes = u32::try_from(entries.len() * item_size)?;
        let mut count = 0;
        let result = unsafe { RasEnumConnectionsW(entries.as_mut_ptr(), &mut bytes, &mut count) };
        if result == 603 {
            if bytes > 16_777_216 {
                return Err("Danh sách kết nối RAS vượt giới hạn.".into());
            }
            entries = vec![
                RASCONNW {
                    dwSize: item_size as u32,
                    ..Default::default()
                };
                (bytes as usize).div_ceil(item_size)
            ];
            continue;
        }
        if result != 0 {
            return Err(format!(
                "Không đọc được trạng thái VPN Windows (mã {result}); chưa đổi tuyến."
            )
            .into());
        }
        if count as usize > entries.len() {
            return Err("Windows trả danh sách RAS không hợp lệ.".into());
        }
        for entry in &entries[..count as usize] {
            // RASCONNW là packed(4) trên Win64: sao chép mảng trước khi tạo slice UTF-16.
            let entry_name = entry.szEntryName;
            let end = entry_name
                .iter()
                .position(|character| *character == 0)
                .unwrap_or(entry_name.len());
            if String::from_utf16_lossy(&entry_name[..end]).to_lowercase() != name.to_lowercase() {
                continue;
            }
            let mut status = RASCONNSTATUSW {
                dwSize: size_of::<RASCONNSTATUSW>() as u32,
                ..Default::default()
            };
            let result = unsafe { RasGetConnectStatusW(entry.hrasconn, &mut status) };
            if result == 6 {
                return Ok(RouteStatus::Stopped);
            }
            if result != 0 {
                return Err(format!("Không kiểm được kết nối VPN Windows (mã {result}).").into());
            }
            return Ok(if status.rasconnstate == RASCS_Connected {
                RouteStatus::Running
            } else {
                RouteStatus::Stopped
            });
        }
        return Ok(RouteStatus::Stopped);
    }
    Err("Danh sách VPN Windows thay đổi liên tục; thử lại sau.".into())
}

struct ServiceHandle(SC_HANDLE);
impl Drop for ServiceHandle {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

pub(super) fn wireguard_status(name: &str) -> AppResult<RouteStatus> {
    let service_name: Vec<_> = format!("WireGuardTunnel${name}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    unsafe {
        let manager = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT);
        if manager.is_null() {
            return Err("Không mở được trình quản lý dịch vụ để kiểm tra WireGuard.".into());
        }
        let manager = ServiceHandle(manager);
        let service = OpenServiceW(manager.0, service_name.as_ptr(), SERVICE_QUERY_STATUS);
        if service.is_null() {
            if GetLastError() == ERROR_SERVICE_DOES_NOT_EXIST {
                return Ok(RouteStatus::Absent);
            }
            return Err("Không đọc được trạng thái dịch vụ WireGuard; chưa đổi tuyến.".into());
        }
        let service = ServiceHandle(service);
        let mut status = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0;
        if QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            ptr::from_mut(&mut status).cast(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        ) == 0
        {
            return Err("Không kiểm được trạng thái dịch vụ WireGuard.".into());
        }
        match status.dwCurrentState {
            SERVICE_RUNNING => Ok(RouteStatus::Running),
            SERVICE_STOPPED => Ok(RouteStatus::Stopped),
            _ => Err("WireGuard đang đổi trạng thái; chờ ổn định rồi thử lại.".into()),
        }
    }
}
