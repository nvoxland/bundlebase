//! A `counted://` URL scheme for tests: a local filesystem under a scheme name
//! that is not `file://`, which records every object-store request.
//!
//! Two uses:
//! - A block or bundle on a store that DataFusion does not know by default,
//!   the same situation as `s3://`, `gs://` or `az://`.
//! - Request-count assertions ("open makes at most N GETs").
//!
//! `counted:///tmp/x/y` addresses the local path `/tmp/x/y`. The request log is
//! process-wide, and tests in one binary run in parallel, so read it with
//! [`counted_requests_under`] and a prefix that only your test uses (a temp
//! directory).

use futures::StreamExt;
use futures::stream::BoxStream;
use object_store::local::LocalFileSystem;
use object_store::path::Path as ObjectPath;
use object_store::{
    CopyOptions, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore,
    PutMultipartOptions, PutOptions, PutPayload, PutResult,
};
use parking_lot::Mutex;
use std::sync::{Arc, Once, OnceLock};

/// The URL scheme name.
pub const COUNTED_SCHEME: &str = "counted";

/// The kind of one recorded request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequestKind {
    Put,
    PutMultipart,
    /// A GET of the whole object.
    Get,
    /// A GET of a byte range.
    GetRange,
    /// A HEAD (metadata only).
    Head,
    Delete,
    List,
    ListWithDelimiter,
    Copy,
}

/// One recorded request: its kind and the object path (or list prefix).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountedRequest {
    pub kind: RequestKind,
    pub path: String,
}

fn log() -> &'static Mutex<Vec<CountedRequest>> {
    static LOG: OnceLock<Mutex<Vec<CountedRequest>>> = OnceLock::new();
    LOG.get_or_init(|| Mutex::new(Vec::new()))
}

fn record(kind: RequestKind, path: &str) {
    log().lock().push(CountedRequest {
        kind,
        path: path.to_string(),
    });
}

/// Every recorded request whose path starts with `prefix`, in order.
///
/// `prefix` is a local path without a leading `/` (object paths have none),
/// for example `tmp/abc` for `counted:///tmp/abc`. A leading `/` is ignored.
pub fn counted_requests_under(prefix: &str) -> Vec<CountedRequest> {
    let prefix = prefix.trim_start_matches('/');
    log()
        .lock()
        .iter()
        .filter(|r| r.path.starts_with(prefix))
        .cloned()
        .collect()
}

/// Number of recorded requests of `kind` under `prefix`.
pub fn count_under(prefix: &str, kind: RequestKind) -> usize {
    counted_requests_under(prefix)
        .iter()
        .filter(|r| r.kind == kind)
        .count()
}

/// Forget the recorded requests under `prefix`.
pub fn reset_counted_requests_under(prefix: &str) {
    let prefix = prefix.trim_start_matches('/');
    log().lock().retain(|r| !r.path.starts_with(prefix));
}

#[derive(Debug)]
struct CountedStore {
    inner: Arc<LocalFileSystem>,
}

impl std::fmt::Display for CountedStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CountedStore({})", self.inner)
    }
}

#[async_trait::async_trait]
impl ObjectStore for CountedStore {
    async fn put_opts(
        &self,
        location: &ObjectPath,
        payload: PutPayload,
        opts: PutOptions,
    ) -> object_store::Result<PutResult> {
        record(RequestKind::Put, location.as_ref());
        self.inner.put_opts(location, payload, opts).await
    }

    async fn put_multipart_opts(
        &self,
        location: &ObjectPath,
        opts: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        record(RequestKind::PutMultipart, location.as_ref());
        self.inner.put_multipart_opts(location, opts).await
    }

    async fn get_opts(
        &self,
        location: &ObjectPath,
        options: GetOptions,
    ) -> object_store::Result<GetResult> {
        let kind = if options.head {
            RequestKind::Head
        } else if options.range.is_some() {
            RequestKind::GetRange
        } else {
            RequestKind::Get
        };
        record(kind, location.as_ref());
        self.inner.get_opts(location, options).await
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, object_store::Result<ObjectPath>>,
    ) -> BoxStream<'static, object_store::Result<ObjectPath>> {
        let locations = locations
            .inspect(|r| {
                if let Ok(p) = r {
                    record(RequestKind::Delete, p.as_ref());
                }
            })
            .boxed();
        self.inner.delete_stream(locations)
    }

    fn list(
        &self,
        prefix: Option<&ObjectPath>,
    ) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        record(RequestKind::List, prefix.map(|p| p.as_ref()).unwrap_or(""));
        self.inner.list(prefix)
    }

    async fn list_with_delimiter(
        &self,
        prefix: Option<&ObjectPath>,
    ) -> object_store::Result<ListResult> {
        record(
            RequestKind::ListWithDelimiter,
            prefix.map(|p| p.as_ref()).unwrap_or(""),
        );
        self.inner.list_with_delimiter(prefix).await
    }

    async fn copy_opts(
        &self,
        from: &ObjectPath,
        to: &ObjectPath,
        options: CopyOptions,
    ) -> object_store::Result<()> {
        record(RequestKind::Copy, from.as_ref());
        self.inner.copy_opts(from, to, options).await
    }
}

/// Delegates the `counted` scheme to the object-store IO factory, which
/// resolves the store through the custom-scheme registry.
struct CountedIOFactory {
    delegate: Arc<dyn crate::io::IOFactory>,
}

#[async_trait::async_trait]
impl crate::io::IOFactory for CountedIOFactory {
    fn schemes(&self) -> &[&str] {
        &[COUNTED_SCHEME]
    }

    async fn create_reader(
        &self,
        url: &url::Url,
        config: Arc<dyn crate::ConfigProvider>,
    ) -> Result<Box<dyn crate::io::IOReadFile>, crate::BundlebaseError> {
        self.delegate.create_reader(url, config).await
    }

    async fn create_lister(
        &self,
        url: &url::Url,
        config: Arc<dyn crate::ConfigProvider>,
    ) -> Result<Box<dyn crate::io::IOReadDir>, crate::BundlebaseError> {
        self.delegate.create_lister(url, config).await
    }

    async fn create_writable_lister(
        &self,
        url: &url::Url,
        config: Arc<dyn crate::ConfigProvider>,
    ) -> Result<Option<Box<dyn crate::io::IOReadWriteDir>>, crate::BundlebaseError> {
        self.delegate.create_writable_lister(url, config).await
    }

    async fn create_writer(
        &self,
        url: &url::Url,
        config: Arc<dyn crate::ConfigProvider>,
    ) -> Result<Option<Box<dyn crate::io::IOReadWriteFile>>, crate::BundlebaseError> {
        self.delegate.create_writer(url, config).await
    }
}

/// Register the `counted://` scheme. Safe to call more than once.
pub fn register_counted_scheme() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let store: Arc<dyn ObjectStore> = Arc::new(CountedStore {
            inner: Arc::new(LocalFileSystem::new()),
        });
        crate::io::register_object_store_scheme(COUNTED_SCHEME, move |url, _config| {
            Ok((Arc::clone(&store), ObjectPath::from(url.path())))
        });
        let delegate = crate::io::io_registry()
            .get_factory("file")
            .expect("file IO factory must be registered");
        crate::io::io_registry().register_dynamic(Arc::new(CountedIOFactory { delegate }));
    });
}

/// `counted://` URL for a local path.
pub fn counted_url(path: &std::path::Path) -> String {
    format!("{}://{}", COUNTED_SCHEME, path.display())
}
