//! Anonymous temporary files bound to a single desktop chat and turn. The
//! client supplies identifiers only, never filesystem paths or blob handles.
use super::{DesktopReply, Duration, Instant, Path, Result, rejected, unavailable};
use flint_storage::TurnImage;
use std::{
    fs::File,
    io::{Read, Seek, Write},
};

struct Upload {
    session: String,
    turn: String,
    id: String,
    file: File,
    mime: String,
    total: u32,
    next: u32,
    touched: Instant,
}

#[derive(Default)]
pub(super) struct Uploads(Vec<Upload>);

/// Move validated files out of the mutable upload area. Queue delays must
/// neither expire them nor let a reused client ID swap in different bytes.
pub(super) struct Reserved {
    uploads: Uploads,
    turn: String,
    ids: Vec<String>,
}

impl Reserved {
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn load(&mut self, session: &str) -> Result<Vec<TurnImage>> {
        self.uploads.load(session, &self.turn, &self.ids)
    }
}

pub(super) struct Chunk {
    pub mime_type: String,
    pub offset: u32,
    pub total_bytes: u32,
    pub data_base64: String,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
}

impl Uploads {
    pub fn selection(
        attachments: Vec<flint_protocol::FollowUpAttachment>,
    ) -> Result<(String, Vec<String>)> {
        let turn = attachments
            .first()
            .ok_or_else(|| rejected("缺少图片"))?
            .turn_id
            .clone();
        if attachments.iter().any(|item| item.turn_id != turn) {
            return Err(rejected("图片必须来自同一轮上传"));
        }
        Ok((
            turn,
            attachments.into_iter().map(|item| item.image_id).collect(),
        ))
    }

    pub fn reserve(&mut self, session: &str, turn: String, ids: Vec<String>) -> Result<Reserved> {
        self.load(session, &turn, &ids)?;
        let files = self
            .0
            .extract_if(.., |item| {
                item.session == session && item.turn == turn && ids.contains(&item.id)
            })
            .collect();
        Ok(Reserved {
            uploads: Uploads(files),
            turn,
            ids,
        })
    }

    pub fn expire(&mut self) {
        self.0
            .retain(|item| item.touched.elapsed() < Duration::from_secs(600));
    }

    pub fn remove(&mut self, session: &str, turn: Option<&str>, id: Option<&str>) {
        self.0.retain(|item| {
            !(item.session == session
                && turn.is_none_or(|s| s == item.turn)
                && id.is_none_or(|s| s == item.id))
        });
    }

    pub fn append(
        &mut self,
        store: &Path,
        reserved: usize,
        session: String,
        turn: String,
        id: String,
        chunk: Chunk,
    ) -> Result<DesktopReply> {
        let Chunk {
            mime_type,
            offset,
            total_bytes,
            data_base64,
        } = chunk;
        if !valid_id(&turn)
            || !valid_id(&id)
            || !(1..=TurnImage::MAX_BYTES).contains(&(total_bytes as usize))
            || !matches!(
                mime_type.as_str(),
                "image/png" | "image/jpeg" | "image/webp"
            )
        {
            return Err(rejected("仅支持 10 MiB 以内的 PNG、JPEG 或 WebP 图片"));
        }
        let bytes = flint_core::decode_image_chunk(&data_base64)
            .map_err(|_| rejected("图片分块编码或长度无效"))?;
        if bytes.len() > total_bytes.saturating_sub(offset) as usize {
            return Err(rejected("图片分块超出声明长度"));
        }
        let index = match self
            .0
            .iter()
            .position(|i| i.session == session && i.turn == turn && i.id == id)
        {
            Some(index) => index,
            None if offset == 0
                && self.0.len() + reserved < 16
                && self
                    .0
                    .iter()
                    .filter(|i| i.session == session && i.turn == turn)
                    .count()
                    < TurnImage::MAX_COUNT =>
            {
                self.0.push(Upload {
                    session,
                    turn,
                    id,
                    file: tempfile::tempfile_in(store).map_err(unavailable)?,
                    mime: mime_type.to_owned(),
                    total: total_bytes,
                    next: 0,
                    touched: Instant::now(),
                });
                self.0.len() - 1
            }
            None => return Err(rejected("图片上传不存在或已达上限，每轮最多 4 张")),
        };
        let item = &mut self.0[index];
        if item.next != offset || item.mime != mime_type || item.total != total_bytes {
            return Err(rejected("图片偏移、类型或长度已变化"));
        }
        if let Err(error) = item.file.write_all(&bytes) {
            self.0.swap_remove(index);
            return Err(unavailable(error));
        }
        item.next += bytes.len() as u32;
        item.touched = Instant::now();
        Ok(DesktopReply::ImageProgress {
            next_offset: item.next,
        })
    }

    pub fn load(&mut self, session: &str, turn: &str, ids: &[String]) -> Result<Vec<TurnImage>> {
        if !(1..=TurnImage::MAX_COUNT).contains(&ids.len()) {
            return Err(rejected("请附加 1 至 4 张图片"));
        }
        let mut images = Vec::with_capacity(ids.len());
        for (n, id) in ids.iter().enumerate() {
            if ids[..n].contains(id) {
                return Err(rejected("图片编号重复"));
            }
            let item = self
                .0
                .iter_mut()
                .find(|i| {
                    i.session == session && i.turn == turn && &i.id == id && i.next == i.total
                })
                .ok_or_else(|| rejected("图片未上传完成或已失效"))?;
            item.file.rewind().map_err(unavailable)?;
            let mut bytes = Vec::with_capacity(item.total as usize);
            (&item.file)
                .take(u64::from(item.total) + 1)
                .read_to_end(&mut bytes)
                .map_err(unavailable)?;
            if bytes.len() != item.total as usize {
                return Err(rejected("图片长度不符"));
            }
            images.push(
                TurnImage::new(&item.mime, bytes)
                    .map_err(|_| rejected("图片格式与内容不符或文件损坏"))?,
            );
        }
        Ok(images)
    }
}
