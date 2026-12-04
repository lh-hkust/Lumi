//! The preview method (T 1.9): the smart bar's preview card, without
//! downloading — 解析 + 采集元数据, no bytes to disk.
//!
//! [`WorkEngine::preview_single_work`] walks exactly the pipeline's
//! first two stages and stops there:
//!
//! * **解析** — the registry routes the paste and parses the target
//!   (short-link expansion included, inside the adapter). A link that
//!   parses to any other kind lands in the same
//!   [`PipelineError::UnsupportedTarget`] bucket the pipeline uses
//!   (the `deferred_target` code — the precise "该链接类型将在批量版本
//!   支持" copy, never the generic 不支持的链接 wording); an
//!   unrecognized paste is `unsupported_link` (J1-E1); an unresolvable
//!   short link is `short_link_unresolved`.
//! * **采集** — `fetch_work_meta` without a session (M1's J1 public
//!   path needs no login). The adapter's paid/DRM refusals surface here
//!   unchanged — `paid_content` / `drm_content` codes the preview card
//!   renders with the disabled button (J1-E2, FR-DL-11).
//!
//! Nothing else: no options snapshot, no run table entry, no disk
//! writes, no progress events. A preview is free to repeat, and a
//! preview followed by Enter re-parses and re-fetches through the real
//! pipeline — the preview never *becomes* a run (the engine stays the
//! single source of run state).

use crate::core::acquisition::error::PipelineError;
use crate::core::acquisition::state::WorkEngine;
use crate::platform::contract::{TargetKind, TargetRef, WorkMeta};

/// The smart bar's preview card (J1 step 1): the normalized metadata a
/// single work's card renders from — cover, title, author, type badge —
/// plus the identity fields the naming preview and the collect button
/// need.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PreviewCard {
    /// The claiming platform's id (e.g. `douyin`).
    pub platform: String,
    /// The work's platform-side id.
    pub work_id: String,
    /// The content shape's stable code: `video` / `image_gallery` /
    /// `image` — the type badge's value.
    pub work_type: String,
    /// The work's title, when the platform names it.
    pub title: Option<String>,
    /// The author's display name.
    pub author_nickname: String,
    /// The author's platform-side id (douyin: sec_uid) — the naming
    /// preview's author layer input.
    pub author_id: String,
    /// The author's avatar URL, when reported.
    pub author_avatar_url: Option<String>,
    /// The cover image URL, when reported.
    pub cover_url: Option<String>,
    /// Unix-epoch seconds of publication, when reported — the naming
    /// preview's date input.
    pub published_at: Option<i64>,
}

impl PreviewCard {
    /// Projects a collected [`WorkMeta`].
    fn of(meta: &WorkMeta) -> Self {
        Self {
            platform: meta.platform.to_string(),
            work_id: meta.work_id.as_str().to_owned(),
            work_type: meta.work_type.code().to_owned(),
            title: meta.title.clone(),
            author_nickname: meta.author.nickname.clone(),
            author_id: meta.author.author_id.as_str().to_owned(),
            author_avatar_url: meta.author.avatar_url.clone(),
            cover_url: meta.cover_url.clone(),
            published_at: meta.published_at,
        }
    }
}

impl WorkEngine {
    /// Previews one pasted link: parse + collect the work's metadata,
    /// nothing else (see the module docs). The failure surface is the
    /// pipeline's own — the same stable codes the run failures use, so
    /// the preview card and the in-progress row render errors from one
    /// vocabulary.
    pub async fn preview_single_work(&self, url: &str) -> Result<PreviewCard, PipelineError> {
        // — 解析 —
        let target = self.registry.parse_url(url).await?;
        // The M1 pipeline runs single works only — the same
        // recognized-but-batch-scope refusal the run pipeline uses.
        if target.kind != TargetKind::SingleWork {
            return Err(PipelineError::UnsupportedTarget {
                platform: target.platform,
                kind: target.kind,
            });
        }
        let TargetRef::Work { work_id } = target.reference else {
            return Err(PipelineError::UnsupportedTarget {
                platform: target.platform,
                kind: target.kind,
            });
        };

        // — 采集（付费/DRM 在适配器层拒绝；错误码原样透出）—
        let Some(adapter) = self.registry.get(target.platform) else {
            return Err(PipelineError::UnsupportedTarget {
                platform: target.platform,
                kind: target.kind,
            });
        };
        // M1's preview path needs no login: the J1 public-content path
        // never depends on a session (the phase risk note — 登录仅增强
        // 能力).
        let meta = adapter.fetch_work_meta(&work_id, None).await?;
        Ok(PreviewCard::of(&meta))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::contract::{
        AdapterError, AuthorId, AuthorMeta, MediaKind, MediaResource, ParsedTarget, PlatformId,
        WorkId, WorkType,
    };
    use async_trait::async_trait;
    use std::sync::Arc;

    /// The preview-only stand-in adapter: claims `preview://` links,
    /// serves one fixed WorkMeta for every work id, and records the
    /// session its fetch received (must be None — the public path).
    struct PreviewAdapter {
        platform: PlatformId,
    }

    #[async_trait]
    impl crate::platform::PlatformAdapter for PreviewAdapter {
        fn platform(&self) -> PlatformId {
            self.platform
        }

        fn capabilities(&self) -> &crate::platform::CapabilityFlags {
            static CAPS: std::sync::OnceLock<crate::platform::CapabilityFlags> =
                std::sync::OnceLock::new();
            CAPS.get_or_init(|| crate::platform::CapabilityFlags {
                supports_single_work: true,
                ..Default::default()
            })
        }

        fn can_parse(&self, url: &str) -> bool {
            url.starts_with("preview://")
        }

        async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
            if url.contains("paid") {
                return Err(AdapterError::PaidContent {
                    platform: self.platform,
                    work_id: WorkId::new("paid"),
                });
            }
            Ok(ParsedTarget {
                platform: self.platform,
                kind: TargetKind::SingleWork,
                reference: TargetRef::Work {
                    work_id: WorkId::new("w-001"),
                },
            })
        }

        async fn fetch_work_meta(
            &self,
            work_id: &WorkId,
            _session: Option<&crate::platform::AdapterSession>,
        ) -> Result<WorkMeta, AdapterError> {
            Ok(WorkMeta {
                platform: self.platform,
                work_id: work_id.clone(),
                work_type: WorkType::ImageGallery,
                author: AuthorMeta {
                    author_id: AuthorId::new("sec-uid-1"),
                    nickname: "作者示例".to_owned(),
                    avatar_url: Some("https://cdn.mock.example/avatar.jpg".to_owned()),
                    bio: None,
                },
                title: Some("图集标题示例".to_owned()),
                description: None,
                cover_url: Some("https://cdn.mock.example/cover.jpg".to_owned()),
                published_at: Some(1_733_241_600),
                media: vec![MediaResource {
                    kind: MediaKind::Image,
                    url: "https://cdn.mock.example/1.jpg".to_owned(),
                    quality: None,
                    position: Some(1),
                    watermarked: false,
                }],
                raw_json: None,
            })
        }

        async fn list_page(
            &self,
            _target: &crate::platform::contract::ListRequest,
            _cursor: Option<crate::platform::PageCursor>,
            _session: Option<&crate::platform::AdapterSession>,
        ) -> Result<crate::platform::PageBatch, AdapterError> {
            Err(AdapterError::UnsupportedLink {
                url: "preview://".to_owned(),
            })
        }
    }

    /// One engine assembled over the preview adapter (in-memory store
    /// collaborators; never touched by the preview path).
    async fn engine() -> Arc<WorkEngine> {
        let store = crate::storage::settings::SettingsStore::open_in_memory().expect("store");
        let library_root = std::env::temp_dir().join(format!(
            "lumicatch-preview-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("the clock is past the epoch")
                .as_nanos()
        ));
        let library = crate::storage::library::LibraryStore::new(
            crate::storage::database::Database::open_in_memory().expect("db"),
            library_root,
        )
        .expect("library");
        let mut registry = crate::platform::AdapterRegistry::new();
        registry.register(Box::new(PreviewAdapter {
            platform: PlatformId::new("preview"),
        }));
        let downloader = crate::storage::download::StreamingDownloader::new(Default::default())
            .expect("downloader");
        Arc::new(WorkEngine::new(
            Arc::new(registry),
            Arc::new(downloader),
            Arc::new(library),
            Arc::new(crate::core::acquisition::SettingsOptionsSource::new(store)),
            Arc::new(crate::core::acquisition::TaskModelStore::new(
                crate::storage::database::Database::open_in_memory().expect("db"),
            )),
        ))
    }

    /// The preview card carries the collected metadata — cover, title,
    /// author, type badge — and lands no run state.
    #[tokio::test]
    async fn preview_collects_metadata_without_a_run() {
        let engine = engine().await;
        let card = engine
            .preview_single_work("preview://work/w-001")
            .await
            .expect("the preview collects");
        assert_eq!(card.platform, "preview");
        assert_eq!(card.work_id, "w-001");
        assert_eq!(card.work_type, "image_gallery");
        assert_eq!(card.title.as_deref(), Some("图集标题示例"));
        assert_eq!(card.author_nickname, "作者示例");
        assert_eq!(card.author_id, "sec-uid-1");
        assert_eq!(card.published_at, Some(1_733_241_600));
        // No run table entry: previews never become runs.
        assert_eq!(engine.run_statuses().len(), 0);
    }

    /// The preview reuses the pipeline's error vocabulary: an
    /// unrecognized link is `unsupported_link` (J1-E1), a paid link is
    /// `paid_content` (J1-E2).
    #[tokio::test]
    async fn preview_surfaces_the_pipeline_error_codes() {
        let engine = engine().await;
        let unrecognized = engine.preview_single_work("https://example.com/nope").await;
        assert_eq!(
            unrecognized.expect_err("no adapter claims it").code(),
            "unsupported_link"
        );
        let paid = engine.preview_single_work("preview://paid/w-001").await;
        assert_eq!(
            paid.expect_err("the adapter refuses").code(),
            "paid_content"
        );
    }

    /// The preview touches no disk below the library root: the store
    /// creates the root itself at assembly, but a preview adds no
    /// platform/author/work layers (only the run pipeline places files).
    #[tokio::test]
    async fn preview_writes_nothing_to_disk() {
        let engine = engine().await;
        engine
            .preview_single_work("preview://work/w-001")
            .await
            .expect("the preview collects");
        let entries = std::fs::read_dir(engine.library_root())
            .expect("the store created the root itself")
            .count();
        assert_eq!(entries, 0, "a preview never creates library layers");
    }
}
