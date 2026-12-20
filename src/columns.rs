// Local presentation state, excluded from SSH connection sync.
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::Duration,
};
type Layouts = HashMap<String, Vec<f32>>;
fn path() -> Option<std::path::PathBuf> {
    if cfg!(test) || std::env::current_exe().ok()?.parent()?.ends_with("deps") {
        return None;
    }
    dirs::data_dir().map(|d| d.join("wqshell/column-widths.json"))
}
static WIDTHS: LazyLock<Mutex<Layouts>> = LazyLock::new(|| {
    Mutex::new(
        path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default(),
    )
});
pub fn load<const N: usize>(key: &str, defaults: [f32; N]) -> [f32; N] {
    let layouts = WIDTHS.lock().unwrap();
    let Some(values) = layouts.get(key).filter(|v| v.len() == N) else {
        return defaults;
    };
    std::array::from_fn(|i| {
        if (40.0..=2000.).contains(&values[i]) {
            values[i]
        } else {
            defaults[i]
        }
    })
}
pub fn save(key: &'static str, widths: Vec<f32>) {
    use std::sync::mpsc;
    static SAVE: LazyLock<mpsc::Sender<()>> = LazyLock::new(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                while rx.recv_timeout(Duration::from_millis(220)).is_ok() {}
                let Some(file) = path() else { continue };
                let Ok(data) = serde_json::to_vec(&*WIDTHS.lock().unwrap()) else {
                    continue;
                };
                let _ = write_layout(&file, &data);
            }
        });
        tx
    });
    WIDTHS.lock().unwrap().insert(key.into(), widths);
    let _ = SAVE.send(());
}

fn write_layout(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(data)?;
    temp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_only_valid_widths_for_matching_layouts() {
        save("sample", vec![120., 0., 3000.]);
        assert_eq!(load("sample", [90., 80., 70.]), [120., 80., 70.]);
        assert_eq!(load("sample", [60.]), [60.]);
        assert_eq!(load("another", [60.]), [60.]);
    }

    #[test]
    fn replaces_saved_layout() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings/widths.json");
        write_layout(&file, b"{}").unwrap();
        let widths = Layouts::from([("network".to_owned(), vec![140., 116.])]);
        write_layout(&file, &serde_json::to_vec(&widths).unwrap()).unwrap();
        assert_eq!(
            serde_json::from_slice::<Layouts>(&std::fs::read(file).unwrap()).unwrap(),
            widths
        );
    }
}
