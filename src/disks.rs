use sysinfo::Disks;

pub struct DiskInfo {
    pub title: String,
    pub mount_point: String,
    pub device_name: String,
    pub kind: String,
    pub file_system: String,
    pub total: u64,
    pub available: u64,
    pub removable: bool,
}

// Gets current information about mounted volumes from the operating system.
pub fn load_disks() -> Result<Vec<DiskInfo>, String> {
    let disks = Disks::new_with_refreshed_list().map_err(|error| error.to_string())?;

    let mut result = Vec::new();

    for disk in &disks {
        let mount_point = disk.mount_point().display().to_string();
        let drive_name = mount_point.trim_end_matches('\\').trim_end_matches('/');
        let kind = if disk.is_removable() {
            "Removable".to_string()
        } else {
            format!("{:?}", disk.kind())
        };

        result.push(DiskInfo {
            title: drive_name.to_string(),
            mount_point,
            device_name: disk.name().to_string_lossy().into_owned(),
            kind,
            file_system: disk.file_system().to_string_lossy().to_string(),
            total: disk.total_space(),
            available: disk.available_space(),
            removable: disk.is_removable(),
        });
    }

    Ok(result)
}
