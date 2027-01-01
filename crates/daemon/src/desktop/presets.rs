//! Read-only suggestions. Only an explicit save can change a workspace preference.
use super::{Desktop, DesktopReply, PriceBook, Result, rejected, unavailable};
use flint_core::{StopHook, lock_directories};
use flint_protocol::{PriceCatalogEntry, StopHookPresetInfo};
use std::path::Path;

pub(super) fn price_catalog() -> DesktopReply {
    DesktopReply::PriceCatalog {
        entries: PriceBook::catalog()
            .iter()
            .map(|item| PriceCatalogEntry {
                provider: item.provider.into(),
                model_id: item.model.into(),
                input_price: item.prices.input_price.clone(),
                output_price: item.prices.output_price.clone(),
                cache_read_price: item.prices.cache_read_price.clone(),
                cache_write_price: item.prices.cache_write_price.clone(),
                catalog_version: item.prices.version.clone(),
            })
            .collect(),
    }
}

impl Desktop {
    pub(super) fn stop_hook_status(&self, workspace: u32) -> Result<DesktopReply> {
        let db = &self.owner.history;
        if db.workspace(workspace).map_err(unavailable)?.is_none() {
            return Err(rejected("工作区不存在"));
        }
        Ok(DesktopReply::StopHook {
            preset: db
                .stop_hook_preset(workspace)
                .map_err(unavailable)?
                .map(Box::new),
            verifier_registered: db.verifiers(workspace).map_err(unavailable)?.is_some(),
        })
    }

    pub(super) fn detect_stop_hooks(&self, workspace: u32) -> Result<Vec<StopHookPresetInfo>> {
        // Check the registered path before git_root canonicalizes it. A replaced
        // ancestor must not redirect even that first lookup through a junction.
        let project = self
            .owner
            .history
            .workspace(workspace)
            .map_err(unavailable)?
            .ok_or_else(|| rejected("工作区不存在"))?;
        let path = Path::new(&project.root_path);
        if !super::workspace::local(path) {
            return Err(rejected("请选择本地项目文件夹"));
        }
        let _guards = lock_directories(path)
            .map_err(|_| rejected("无法安全读取项目目录，请检查路径与访问权限"))?;
        let root = self.git_root(workspace)?;
        StopHook::detect_presets(&root)
            .map_err(|_| rejected("无法安全读取项目目录，请检查路径与访问权限"))?
            .into_iter()
            .map(|preset| {
                let (stack, name) = match preset.program {
                    "cargo" => ("rust", "Rust"),
                    "npm" => ("node", "Node.js"),
                    "pytest" => ("python", "Python"),
                    "flutter" => ("flutter", "Flutter"),
                    "go" => ("go", "Go"),
                    _ => return Err(rejected("未知的验证预设")),
                };
                Ok(StopHookPresetInfo {
                    id: preset.id,
                    stack: stack.into(),
                    label_zh: format!("{name} 测试"),
                    label_en: format!("{name} tests"),
                    description_zh: preset.description_zh.into(),
                    description_en: preset.description_en.into(),
                    program: preset.program.into(),
                    args: preset.args.iter().map(|&arg| arg.to_owned()).collect(),
                    timeout_secs: preset.timeout.as_secs().try_into().map_err(unavailable)?,
                    relative_workdir: preset
                        .working_directory
                        .to_str()
                        .ok_or_else(|| rejected("项目目录名称无效"))?
                        .into(),
                })
            })
            .collect()
    }

    pub(super) fn save_stop_hook(
        &self,
        workspace: u32,
        id: &str,
        timeout: u32,
    ) -> Result<DesktopReply> {
        if !(1..=3600).contains(&timeout) {
            return Err(rejected("超时时间应为 1 至 3600 秒"));
        }
        let mut preset = self
            .detect_stop_hooks(workspace)?
            .into_iter()
            .find(|preset| preset.id == id)
            .ok_or_else(|| rejected("预设已不可用，请重新检测项目"))?;
        preset.timeout_secs = timeout;
        self.owner
            .history
            .set_stop_hook_preset(workspace, Some(&preset))
            .map_err(unavailable)?;
        self.stop_hook_status(workspace)
    }
}
