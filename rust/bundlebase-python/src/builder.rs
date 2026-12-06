use super::commit::PyCommit;
use crate::utils::convert_py_params;
use ::bundlebase::bundle::BundleBuilder;
use ::bundlebase::bundle::{BundleChange, BundleFacade, BundleStatus};
use ::bundlebase::source::{FetchResults, FetchedSource, SyncMode};
use bundlebase::bundle::JoinTypeOption;
use bundlebase_command::{BundleBuilderExt, BundleFacadeCommandExt};
use pyo3::prelude::*;
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

#[pyclass(skip_from_py_object)]
#[derive(Clone)]
pub struct PyChange {
    #[pyo3(get)]
    id: String,
    #[pyo3(get)]
    description: String,
    #[pyo3(get)]
    operation_count: usize,
}

impl PyChange {
    pub fn from_rust(change: &BundleChange) -> Self {
        PyChange {
            id: change.id.to_string(),
            description: change.description.clone(),
            operation_count: change.operations.len(),
        }
    }
}

/// Bundle status showing uncommitted changes.
#[pyclass(skip_from_py_object)]
#[derive(Clone)]
pub struct PyBundleStatus {
    #[pyo3(get)]
    changes: Vec<PyChange>,
    #[pyo3(get)]
    change_count: usize,
    #[pyo3(get)]
    total_operations: usize,
}

#[pymethods]
impl PyBundleStatus {
    /// Check if there are any uncommitted changes
    fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Get a string representation of the status
    fn __str__(&self) -> String {
        self.to_string()
    }

    /// Get a debug representation of the status
    fn __repr__(&self) -> String {
        format!("PyBundleStatus({})", self)
    }
}

impl PyBundleStatus {
    fn from_rust(status: &BundleStatus) -> Self {
        let changes: Vec<PyChange> = status.changes().iter().map(PyChange::from_rust).collect();
        let change_count = changes.len();
        let total_operations = status.operations_count();

        PyBundleStatus {
            changes,
            change_count,
            total_operations,
        }
    }
}

impl std::fmt::Display for PyBundleStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_empty() {
            write!(f, "No uncommitted changes")
        } else {
            write!(
                f,
                "Bundle Status: {} change(s), {} total operation(s)",
                self.change_count, self.total_operations
            )?;
            for (idx, change) in self.changes.iter().enumerate() {
                write!(
                    f,
                    "\n  [{}] {} ({} operation{})",
                    idx + 1,
                    change.description,
                    change.operation_count,
                    if change.operation_count == 1 { "" } else { "s" }
                )?;
            }
            Ok(())
        }
    }
}

/// Per-source-location record for a fetch action (add or replace).
///
/// Note: this is *not* one record per bundle block. With ``MIN BATCH``,
/// multiple source locations can collapse into a single batch block — every
/// original source location still gets its own ``PyFetchedSource`` entry.
#[pyclass(skip_from_py_object)]
#[derive(Clone)]
pub struct PyFetchedSource {
    /// On-disk path of the bundle block this source location was attached to.
    /// Multiple ``PyFetchedSource`` entries can share the same value when
    /// batching merged them into one block.
    #[pyo3(get)]
    pub attach_location: String,
    /// The connector-reported source location identifier.
    #[pyo3(get)]
    pub source_location: String,
}

impl PyFetchedSource {
    pub fn from_rust(block: &FetchedSource) -> Self {
        PyFetchedSource {
            attach_location: block.attach_location.clone(),
            source_location: block.source_location.clone(),
        }
    }
}

#[pymethods]
impl PyFetchedSource {
    fn __repr__(&self) -> String {
        format!(
            "FetchedSource(attach_location='{}', source_location='{}')",
            self.attach_location, self.source_location
        )
    }
}

/// Results from fetching a single source.
#[pyclass(skip_from_py_object)]
#[derive(Clone)]
pub struct PyFetchResults {
    /// Connector name (e.g., "remote_dir", "web_scrape")
    #[pyo3(get)]
    pub connector: String,
    /// Stable identifier for this source — pass to ``DESCRIBE SOURCE`` for
    /// full configuration.
    #[pyo3(get)]
    pub source_id: String,
    /// Pack name ("base" or join name)
    #[pyo3(get)]
    pub pack: String,
    /// Source locations newly added by this fetch (one entry per
    /// `DiscoveredLocation`, not per bundle block).
    #[pyo3(get)]
    pub added: Vec<PyFetchedSource>,
    /// Source locations whose content changed and was re-attached.
    #[pyo3(get)]
    pub replaced: Vec<PyFetchedSource>,
    /// Source locations no longer reported by the connector and detached.
    #[pyo3(get)]
    pub removed: Vec<String>,
}

impl PyFetchResults {
    pub fn from_rust(results: &FetchResults) -> Self {
        PyFetchResults {
            connector: results.connector.clone(),
            source_id: results.source_id.to_string(),
            pack: results.pack.clone(),
            added: results
                .added
                .iter()
                .map(PyFetchedSource::from_rust)
                .collect(),
            replaced: results
                .replaced
                .iter()
                .map(PyFetchedSource::from_rust)
                .collect(),
            removed: results
                .removed
                .iter()
                .map(|r| r.source_location.clone())
                .collect(),
        }
    }
}

#[pymethods]
impl PyFetchResults {
    /// Total number of actions (added + replaced + removed).
    fn total_count(&self) -> usize {
        self.added.len() + self.replaced.len() + self.removed.len()
    }

    /// Check if there were any changes.
    fn is_empty(&self) -> bool {
        self.added.is_empty() && self.replaced.is_empty() && self.removed.is_empty()
    }

    fn __repr__(&self) -> String {
        format!(
            "FetchResults(connector='{}', source_id='{}', pack='{}', added={}, replaced={}, removed={})",
            self.connector,
            self.source_id,
            self.pack,
            self.added.len(),
            self.replaced.len(),
            self.removed.len()
        )
    }
}

#[pyclass(skip_from_py_object)]
#[derive(Clone)]
pub struct PyBundleBuilder {
    inner: Arc<BundleBuilder>,
}

/// Helper function to create a PyErr with operation context
fn to_py_error<E: std::fmt::Display>(err: E) -> PyErr {
    PyErr::new::<pyo3::exceptions::PyValueError, _>(err.to_string())
}

/// Helper function to create a PyErr with operation context description
fn to_py_error_ctx<E: std::fmt::Display>(context: &str, err: E) -> PyErr {
    PyErr::new::<pyo3::exceptions::PyValueError, _>(format!("{}: {}", context, err))
}

/// Map a bundlebase error message to the most appropriate Python exception.
///
/// `BundlebaseError` is an untyped boxed error, so classification is by message
/// content. Only clearly filesystem-missing cases are mapped to
/// `FileNotFoundError` (a much better UX for a missing bundle/file than the
/// generic `ValueError`); everything else stays `ValueError` to preserve the
/// broad contract. Anchored on specific, unambiguous phrases to avoid
/// misclassifying logical "not found" errors (e.g. "Column not found").
pub(crate) fn map_bundlebase_error<E: std::fmt::Display>(err: E) -> PyErr {
    let msg = err.to_string();
    if msg.contains("No bundle found") || msg.contains("No such file or directory") {
        PyErr::new::<pyo3::exceptions::PyFileNotFoundError, _>(msg)
    } else {
        PyErr::new::<pyo3::exceptions::PyValueError, _>(msg)
    }
}

#[pymethods]
impl PyBundleBuilder {
    #[getter]
    fn id(&self) -> String {
        self.inner.bundle().id().to_string()
    }

    #[getter]
    fn name(&self) -> Option<String> {
        self.inner.bundle().name().map(|s| s.to_string())
    }

    /// Set the bundle name. Mutates the bundle in place.
    fn set_name<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .set_name(name.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to set name", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    #[getter]
    fn description(&self) -> Option<String> {
        self.inner.bundle().description().map(|s| s.to_string())
    }

    /// Set the bundle description. Mutates the bundle in place and returns it for chaining.
    fn set_description<'py>(
        slf: PyRef<'_, Self>,
        description: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let description = description.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .set_description(description.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to set description", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Attach a semantic description to a column (the "what this column means"
    /// half of the semantic layer). Travels in the bundle and is surfaced to
    /// agents and BI tools. Mutates the bundle in place and returns it for chaining.
    fn describe_column<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        description: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let description = description.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .describe_column(&name, &description)
                .await
                .map_err(|e| to_py_error_ctx("Failed to describe column", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Apply an Ossie dict as granular native metadata edits. With replace=True,
    /// omitted supported metadata is cleared. The dataset schema is not changed.
    #[pyo3(signature = (document, replace=false))]
    fn apply_semantic_model<'py>(
        &self,
        document: &Bound<'_, pyo3::types::PyDict>,
        replace: bool,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let document = super::semantic::value_from_py(document.as_any())?;
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .apply_semantic_model(&document, replace)
                .await
                .map_err(|e| to_py_error_ctx("Failed to apply semantic model", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }))
        })
    }

    /// Preview the ordinary operations a document would apply without mutating.
    #[pyo3(signature = (document, replace=false))]
    fn preview_semantic_model<'py>(
        &self,
        document: &Bound<'_, pyo3::types::PyDict>,
        replace: bool,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let document = super::semantic::value_from_py(document.as_any())?;
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let operations = ::bundlebase::bundle::semantic_model::document_operations(
                &inner, &document, replace,
            )
            .await
            .map_err(|e| to_py_error_ctx("Failed to preview semantic model", e))?;
            Ok(operations
                .into_iter()
                .map(super::operation::PyOperation::new)
                .collect::<Vec<_>>())
        })
    }

    /// Import an Ossie JSON/YAML file through the normal storage abstraction.
    #[pyo3(signature = (path, replace=false))]
    fn import_semantic_model<'py>(
        &self,
        path: String,
        replace: bool,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .import_semantic_model(&path, replace)
                .await
                .map_err(|e| to_py_error_ctx("Failed to import semantic model", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }))
        })
    }

    #[pyo3(signature = (name, label=None))]
    fn set_column_label<'py>(
        &self,
        name: String,
        label: Option<String>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        use bundlebase_command::builder::{AlterColumnCommand, SemanticPropertyChange};
        super::semantic::mutate(
            py,
            self.inner.clone(),
            bundlebase_command::BundleCommand::AlterColumn(AlterColumnCommand {
                name,
                change: SemanticPropertyChange::Label(label),
            }),
        )
    }

    fn set_metric_expression<'py>(
        &self,
        name: String,
        expression: String,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        use bundlebase_command::builder::{AlterMetricCommand, SemanticPropertyChange};
        super::semantic::mutate(
            py,
            self.inner.clone(),
            bundlebase_command::BundleCommand::AlterMetric(AlterMetricCommand {
                name,
                change: SemanticPropertyChange::Expression(expression),
            }),
        )
    }

    #[pyo3(signature = (name, description=None))]
    fn set_metric_description<'py>(
        &self,
        name: String,
        description: Option<String>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        use bundlebase_command::builder::{AlterMetricCommand, SemanticPropertyChange};
        super::semantic::mutate(
            py,
            self.inner.clone(),
            bundlebase_command::BundleCommand::AlterMetric(AlterMetricCommand {
                name,
                change: SemanticPropertyChange::Description(description),
            }),
        )
    }

    /// Set or clear AI context on model/dataset/column/metric. Column and metric
    /// targets require name; member optionally edits one structured context key.
    #[pyo3(signature = (target, context=None, *, name=None, member=None))]
    fn set_ai_context<'py>(
        &self,
        target: &str,
        context: Option<&Bound<'_, PyAny>>,
        name: Option<String>,
        member: Option<String>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        use bundlebase_command::builder::{
            AlterColumnCommand, AlterDatasetCommand, AlterMetricCommand, AlterSemanticModelCommand,
            SemanticPropertyChange,
        };
        use bundlebase_command::BundleCommand;
        let change = SemanticPropertyChange::AiContext {
            member,
            value: context.map(super::semantic::value_from_py).transpose()?,
        };
        let command = match (target, name) {
            ("model", None) => {
                BundleCommand::AlterSemanticModel(AlterSemanticModelCommand { change })
            }
            ("dataset", None) => BundleCommand::AlterDataset(AlterDatasetCommand { change }),
            ("column", Some(name)) => {
                BundleCommand::AlterColumn(AlterColumnCommand { name, change })
            }
            ("metric", Some(name)) => {
                BundleCommand::AlterMetric(AlterMetricCommand { name, change })
            }
            _ => {
                return Err(to_py_error(
                    "target must be model/dataset without name, or column/metric with name",
                ))
            }
        };
        super::semantic::mutate(py, self.inner.clone(), command)
    }

    /// Define (or redefine) a named metric — a canonical, reusable aggregate
    /// expression (the "how to compute the numbers" half of the semantic layer).
    /// Travels in the bundle and is surfaced to agents. Mutates the bundle in
    /// place and returns it for chaining.
    #[pyo3(signature = (name, expression, description=None))]
    fn define_metric<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        expression: &str,
        description: Option<String>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let expression = expression.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .define_metric(&name, &expression, description.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to define metric", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Remove a named metric. Dropping a name that was never defined is a
    /// no-op. Mutates the bundle in place and returns it for chaining.
    fn drop_metric<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .drop_metric(&name)
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop metric", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Save a configuration value to the bundle manifest. Mutates the bundle in place and returns it for chaining.
    ///
    /// # Arguments
    /// * `scope` - Scope ("" for global default, or path like "s3/bucket" or "prod")
    /// * `key` - Configuration key
    /// * `value` - Configuration value
    fn save_config<'py>(
        slf: PyRef<'_, Self>,
        scope: &str,
        key: &str,
        value: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let scope = super::bundle_config::parse_scope(scope)?;
        let inner = slf.inner.clone();
        let key = key.to_string();
        let value = value.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .save_config(&scope, key.as_str(), value.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to save config", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Set a runtime config value (session-only, highest priority).
    ///
    /// Unlike save_config, this does not persist the value to the bundle manifest.
    /// It only affects the current session.
    fn set_config<'py>(
        slf: PyRef<'_, Self>,
        scope: &str,
        key: &str,
        value: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let scope = super::bundle_config::parse_scope(scope)?;
        let inner = slf.inner.clone();
        let key = key.to_string();
        let value = value.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .set_config(&scope, &key, &value)
                .await
                .map_err(|e| to_py_error_ctx("Failed to set config", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    #[pyo3(signature = (name, from_, platform="*/*"))]
    fn import_function<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        from_: &str,
        platform: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let from_ = from_.to_string();
        let platform = platform.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .import_function(&name, &from_, &platform)
                .await
                .map_err(|e| to_py_error_ctx("Failed to load function", e))?;

            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    #[pyo3(signature = (name, from_, platform="*/*"))]
    fn import_temp_function<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        from_: &str,
        platform: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let from_ = from_.to_string();
        let platform = platform.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .import_temp_function(&name, &from_, &platform)
                .await
                .map_err(|e| to_py_error_ctx("Failed to load temporary function", e))?;

            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Rename a function to a new dotted name.
    ///
    /// Renames all entries, deregisters old UDFs, and re-registers under the new name.
    ///
    /// # Arguments
    /// * `old_name` - Current function name (e.g., "acme.double_val")
    /// * `new_name` - New function name (e.g., "acme.double_val_v2")
    fn rename_function<'py>(
        slf: PyRef<'_, Self>,
        old_name: &str,
        new_name: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let old_name = old_name.to_string();
        let new_name = new_name.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .rename_function(&old_name, &new_name)
                .await
                .map_err(|e| to_py_error_ctx("Failed to rename function", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    #[pyo3(signature = (name, platform=None))]
    fn drop_function<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        platform: Option<&str>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let platform = platform.map(|s| s.to_string());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .drop_function(&name, platform.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop function", e))?;

            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Drop a temporary function.
    ///
    /// # Arguments
    /// * `name` - The dotted function name (e.g., "acme.double_val")
    /// * `platform` - Optional platform filter (e.g., "linux/amd64"). None drops all.
    ///
    /// Returns a message describing what was dropped.
    #[pyo3(signature = (name, platform=None))]
    fn drop_temp_function<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        platform: Option<&str>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let platform = platform.map(|s| s.to_string());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let count = inner
                .drop_temp_function(&name, platform.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop temporary function", e))?;
            Ok(format!(
                "Dropped {} temporary function entries for: {}",
                count, name
            ))
        })
    }

    #[pyo3(signature = (location, pack="base"))]
    fn attach<'py>(
        slf: PyRef<'_, Self>,
        location: &str,
        pack: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let location = location.to_string();
        let pack = if pack == "base" {
            None
        } else {
            Some(pack.to_string())
        };
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .attach(location.as_str(), pack.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to attach", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Detach a data block from the bundle by its location.
    ///
    /// Removes a previously attached block from the bundle. The block is
    /// identified by its location (URL).
    ///
    /// # Arguments
    /// * `location` - The location (URL) of the block to detach
    ///
    /// # Example
    /// ```python
    /// bundle = await bundle.detach_block("s3://bucket/data.parquet")
    /// ```
    fn detach_block<'py>(
        slf: PyRef<'_, Self>,
        location: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let location = location.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .detach_block(location.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to detach block", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Replace a block's data location in the bundle.
    ///
    /// Changes where a block's data is read from without changing the block's
    /// identity. Useful when data files are moved to a new location.
    ///
    /// # Arguments
    /// * `old_location` - The current location (URL) of the block
    /// * `new_location` - The new location (URL) to read data from
    ///
    /// # Example
    /// ```python
    /// bundle = await bundle.replace_block(
    ///     "s3://old-bucket/data.parquet",
    ///     "s3://new-bucket/data.parquet"
    /// )
    /// ```
    fn replace_block<'py>(
        slf: PyRef<'_, Self>,
        old_location: &str,
        new_location: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let old_location = old_location.to_string();
        let new_location = new_location.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .replace_block(old_location.as_str(), new_location.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to replace block", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    fn drop_column<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .drop_column(name.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop column", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    #[pyo3(signature = (id, name, description, content))]
    fn create_report<'py>(
        slf: PyRef<'_, Self>,
        id: &str,
        name: &str,
        description: &str,
        content: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let id = id.to_string();
        let name = name.to_string();
        let description = description.to_string();
        let content = content.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .create_report(&id, &name, &description, &content)
                .await
                .map_err(|e| to_py_error_ctx("Failed to create report", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    fn drop_report<'py>(
        slf: PyRef<'_, Self>,
        id: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let id = id.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .drop_report(&id)
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop report", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    #[pyo3(signature = (id, output, no_branding=false))]
    fn generate_report<'py>(
        slf: PyRef<'_, Self>,
        id: &str,
        output: &str,
        no_branding: bool,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let id = id.to_string();
        let output = output.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let reports = inner.reports();
            let report = reports.get(&id).ok_or_else(|| {
                PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
                    "Report '{}' not found",
                    id
                ))
            })?;

            let resolver = super::bundle::PyBundleResolver::new(inner.clone());
            let msg = bundlebase_report::generate_report(
                &report.content,
                &resolver,
                &output,
                !no_branding,
            )
            .await
            .map_err(|e| to_py_error_ctx("Failed to generate report", e))?;

            Ok(msg)
        })
    }

    #[pyo3(signature = (name, expression))]
    fn add_column<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        expression: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let expression = expression.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .add_column(&name, &expression)
                .await
                .map_err(|e| to_py_error_ctx("Failed to add column", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    fn cast_column<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        new_type: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let new_type = new_type.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .cast_column(&name, &new_type)
                .await
                .map_err(|e| to_py_error_ctx("Failed to cast column", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    fn normalize_column_names<'py>(
        slf: PyRef<'_, Self>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .normalize_column_names()
                .await
                .map_err(|e| to_py_error_ctx("Failed to normalize column names", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    fn rename_column<'py>(
        slf: PyRef<'_, Self>,
        old_name: &str,
        new_name: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let old_name = old_name.to_string();
        let new_name = new_name.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .rename_column(old_name.as_str(), new_name.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to rename column", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    #[pyo3(signature = (name, expression, location=None, join_type=None))]
    fn join<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        expression: &str,
        location: Option<&str>,
        join_type: Option<&str>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let location = location.map(|s| s.to_string());
        let expression = expression.to_string();
        let join_type = join_type.map(|s| s.to_string());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let join_type_option = match &join_type {
                None => JoinTypeOption::Inner,
                Some(jt) => {
                    let jt_lower = jt.to_lowercase();
                    match jt_lower.as_str() {
                        "inner" => JoinTypeOption::Inner,
                        "left" => JoinTypeOption::Left,
                        "right" => JoinTypeOption::Right,
                        "full" => JoinTypeOption::Full,
                        _ => {
                            return Err(to_py_error(format!(
                                    "'{}' is not a valid join type. Valid options: Inner, Left, Right, Full",
                                    jt
                                )));
                        }
                    }
                }
            };

            inner
                .join(
                    name.as_str(),
                    expression.as_str(),
                    location.as_deref(),
                    join_type_option,
                )
                .await
                .map_err(|e| to_py_error_ctx("Failed to create join", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Create a data source for a pack.
    ///
    /// A source specifies where to look for data files (e.g., S3 bucket prefix)
    /// and patterns to filter which files to include.
    ///
    /// # Arguments
    /// * `connector` - Connector name (e.g., "remote_dir" for built-in, "acme.weather" for custom)
    /// * `args` - Optional connector-specific arguments. For "remote_dir":
    ///   - "url" (required): Directory URL to list (e.g., "s3://bucket/data/")
    ///   - "patterns" (optional): Comma-separated glob patterns (e.g., "**/*.parquet,**/*.csv")
    /// * `pack` - Which pack to create the source for:
    ///   - "base" (default): The base pack
    ///   - A join name: A joined pack by its join name
    /// * `fetch` - Run the implicit FETCH that normally follows source
    ///   definition. Set to ``False`` to ship an "empty" bundle whose
    ///   recipients fetch their own data (default: True).
    #[pyo3(signature = (connector, args=None, pack="base", *, fetch=true))]
    fn create_source<'py>(
        slf: PyRef<'_, Self>,
        connector: &str,
        args: Option<HashMap<String, String>>,
        pack: &str,
        fetch: bool,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let args = args.unwrap_or_default();
        let connector = connector.to_string();
        let pack = if pack == "base" {
            None
        } else {
            Some(pack.to_string())
        };
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .create_source(&connector, args, pack.as_deref(), fetch)
                .await
                .map_err(|e| to_py_error_ctx("Failed to create source", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Load a named connector (persisted).
    ///
    /// # Arguments
    /// * `name` - Dot-separated connector name (e.g., "acme.weather")
    /// * `from_` - The runtime URI (e.g., "ipc::./bin", "ffi::./lib.so")
    /// * `platform` - Docker-style platform string (e.g., "*/*", "linux/amd64")
    /// * `src` - Optional path to a source archive (zip) bundled alongside the
    ///   connector and recoverable via `EXPORT SOURCE`.
    #[pyo3(signature = (name, from_, platform="*/*", *, src=None))]
    fn import_connector<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        from_: &str,
        platform: &str,
        src: Option<&str>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let from_ = from_.to_string();
        let platform = platform.to_string();
        let src = src.map(|s| s.to_string());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .import_connector(&name, &from_, &platform, src.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to load connector", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Load a temporary connector at runtime only (not persisted).
    ///
    /// # Arguments
    /// * `name` - The connector name
    /// * `from_` - The from string (e.g., "python::mod:Class", "ipc::./source")
    /// * `platform` - Docker-style platform string (e.g., "*/*", "linux/amd64")
    #[pyo3(signature = (name, from_, platform="*/*"))]
    fn import_temp_connector<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        from_: &str,
        platform: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let from_ = from_.to_string();
        let platform = platform.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .import_temp_connector(&name, &from_, &platform)
                .await
                .map_err(|e| to_py_error_ctx("Failed to load temporary connector", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Rename a connector to a new dotted name.
    ///
    /// Renames all entries and updates sources referencing the old connector name.
    ///
    /// # Arguments
    /// * `old_name` - Current connector name (e.g., "acme.weather")
    /// * `new_name` - New connector name (e.g., "acme.weather_v2")
    fn rename_connector<'py>(
        slf: PyRef<'_, Self>,
        old_name: &str,
        new_name: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let old_name = old_name.to_string();
        let new_name = new_name.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .rename_connector(&old_name, &new_name)
                .await
                .map_err(|e| to_py_error_ctx("Failed to rename connector", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Drop a connector. Without a platform, removes the entire definition.
    /// With a platform, removes only that platform.
    ///
    /// # Arguments
    /// * `name` - The dotted connector name (e.g., "acme.weather")
    /// * `platform` - Optional platform filter (e.g., "linux/amd64"). None drops entire connector.
    #[pyo3(signature = (name, platform=None))]
    fn drop_connector<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        platform: Option<&str>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let platform = platform.map(|s| s.to_string());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .drop_connector(&name, platform.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop connector", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Drop runtime-only connector (session-only, no operation created).
    ///
    /// # Arguments
    /// * `name` - The dotted connector name (e.g., "acme.weather")
    /// * `platform` - Optional platform filter (e.g., "linux/amd64"). None drops all.
    ///
    /// Returns the number of entries removed.
    #[pyo3(signature = (name, platform=None))]
    fn drop_temp_connector<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        platform: Option<&str>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let platform = platform.map(|s| s.to_string());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let count = inner
                .drop_temp_connector(&name, platform.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop temporary connector", e))?;
            Ok(format!(
                "Dropped {} temporary connector entries for: {}",
                count, name
            ))
        })
    }

    /// Fetch from sources for a pack - discover and attach new files.
    ///
    /// # Arguments
    /// * `pack` - Which pack to fetch sources for ("base" for base pack, or a join name)
    /// * `mode` - Sync mode: "add", "update", or "sync".
    ///
    /// Returns a list of FetchResults, one for each source in the pack.
    fn fetch<'py>(
        slf: PyRef<'_, Self>,
        pack: &str,
        mode: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let pack = pack.to_string();
        let sync_mode =
            SyncMode::from_arg(mode).map_err(|e| to_py_error_ctx("Invalid sync mode", e))?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let results = inner
                .fetch(&pack, sync_mode)
                .await
                .map_err(|e| to_py_error_ctx("Failed to fetch", e))?;
            let py_results: Vec<PyFetchResults> =
                results.iter().map(PyFetchResults::from_rust).collect();
            Ok(py_results)
        })
    }

    /// Fetch from all defined sources - discover and attach new files.
    ///
    /// # Arguments
    /// * `mode` - Sync mode: "add", "update", or "sync".
    ///
    /// Returns a list of FetchResults, one for each source across all packs.
    fn fetch_all<'py>(
        slf: PyRef<'_, Self>,
        mode: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let sync_mode =
            SyncMode::from_arg(mode).map_err(|e| to_py_error_ctx("Invalid sync mode", e))?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let results = inner
                .fetch_all(sync_mode)
                .await
                .map_err(|e| to_py_error_ctx("Failed to fetch all", e))?;
            let py_results: Vec<PyFetchResults> =
                results.iter().map(PyFetchResults::from_rust).collect();
            Ok(py_results)
        })
    }

    /// Returns the underlying PyArrow record batches for manual conversion.
    ///
    /// WARNING: This method materializes the entire dataset into memory.
    /// For large datasets, use `as_pyarrow_stream()` instead which streams
    /// data in batches without loading everything into memory.
    ///
    /// Recommended alternatives:
    /// - `to_pandas()` / `to_polars()` - stream batches but accumulate the final result (~2x peak memory)
    /// - `as_pyarrow_stream()` - bounded-memory incremental processing
    fn as_pyarrow<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let dataframe = inner
                .dataframe()
                .await
                .map_err(|e| PyErr::new::<pyo3::exceptions::PyValueError, _>(e.to_string()))?;

            let dataframe = (*dataframe).clone();
            let record_batches = dataframe
                .collect()
                .await
                .map_err(|e| PyErr::new::<pyo3::exceptions::PyRuntimeError, _>(e.to_string()))?;
            // Convert to PyArrow using the ToPyArrow trait with the Python GIL context
            use arrow::pyarrow::ToPyArrow;
            Python::attach(|py| -> PyResult<pyo3::Py<pyo3::PyAny>> {
                record_batches.to_pyarrow(py).map(|obj| obj.unbind())
            })
        })
    }

    #[doc = "Returns a streaming PyRecordBatchStream for processing large datasets without loading everything into memory."]
    fn as_pyarrow_stream<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let dataframe = inner
                .dataframe()
                .await
                .map_err(|e| PyErr::new::<pyo3::exceptions::PyValueError, _>(e.to_string()))?;

            let dataframe = (*dataframe).clone();

            // Convert DFSchema to Arrow Schema
            let schema = std::sync::Arc::new(dataframe.schema().as_arrow().clone());

            // Execute as stream instead of collecting all batches
            let stream = dataframe
                .execute_stream()
                .await
                .map_err(|e| PyErr::new::<pyo3::exceptions::PyRuntimeError, _>(e.to_string()))?;

            Python::attach(|py| {
                Py::new(
                    py,
                    super::record_batch_stream::PyRecordBatchStream::new(stream, schema),
                )
            })
        })
    }

    #[pyo3(signature = (data_dir=None))]
    fn extend<'py>(
        slf: PyRef<'_, Self>,
        data_dir: Option<&str>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let data_dir_owned = data_dir.map(|s| s.to_string());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let new_builder = inner
                .extend(data_dir_owned.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to extend bundle", e))?;
            Ok(PyBundleBuilder { inner: new_builder })
        })
    }

    #[pyo3(signature = (sql, params=None, hard_limit=None))]
    fn query<'py>(
        slf: PyRef<'_, Self>,
        sql: &str,
        params: Option<Vec<Py<PyAny>>>,
        hard_limit: Option<usize>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let sql = sql.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let params_vec = if let Some(params_list) = params {
                convert_py_params(params_list)?
            } else {
                vec![]
            };

            let stream = inner
                .query(sql.as_str(), params_vec, hard_limit)
                .await
                .map_err(|e| {
                    PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
                        "Failed to execute query: {}\n  SQL: {}",
                        e, sql
                    ))
                })?;

            let schema = std::sync::Arc::new(stream.schema().as_ref().clone());
            Python::attach(|py| {
                Py::new(
                    py,
                    super::record_batch_stream::PyRecordBatchStream::new(stream, schema),
                )
                .map_err(to_py_error)
            })
        })
    }

    #[pyo3(signature = (query, params=None))]
    fn filter<'py>(
        slf: PyRef<'_, Self>,
        query: &str,
        params: Option<Vec<Py<PyAny>>>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let query = query.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let params_vec = if let Some(params_list) = params {
                convert_py_params(params_list)?
            } else {
                vec![]
            };

            inner
                .filter(query.as_str(), params_vec)
                .await
                .map_err(|e| to_py_error_ctx("Failed to apply filter", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Delete rows matching a WHERE condition.
    ///
    /// Returns the number of deleted rows.
    fn delete<'py>(
        slf: PyRef<'_, Self>,
        where_clause: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let where_clause = where_clause.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .delete(&where_clause)
                .await
                .map_err(|e| to_py_error_ctx("Failed to delete rows", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Register an always-delete rule and immediately delete matching rows.
    fn always_delete<'py>(
        slf: PyRef<'_, Self>,
        where_clause: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let where_clause = where_clause.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .always_delete(&where_clause)
                .await
                .map_err(|e| to_py_error_ctx("Failed to set always-delete rule", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Remove always-delete rules.
    #[pyo3(signature = (where_clause=None))]
    fn drop_always_delete<'py>(
        slf: PyRef<'_, Self>,
        where_clause: Option<&str>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let where_clause = where_clause.map(|s| s.to_string());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .drop_always_delete(where_clause.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop always-delete rule", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Register an always-update rule and immediately update matching rows.
    fn always_update<'py>(
        slf: PyRef<'_, Self>,
        set_where: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let set_where = set_where.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .always_update(&set_where)
                .await
                .map_err(|e| to_py_error_ctx("Failed to set always-update rule", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Remove always-update rules.
    #[pyo3(signature = (rule_text=None))]
    fn drop_always_update<'py>(
        slf: PyRef<'_, Self>,
        rule_text: Option<&str>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let rule_text = rule_text.map(|s| s.to_string());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .drop_always_update(rule_text.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop always-update rule", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Execute an UPDATE statement.
    fn update<'py>(
        slf: PyRef<'_, Self>,
        set_where: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let set_where = set_where.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .update(&set_where)
                .await
                .map_err(|e| to_py_error_ctx("Failed to execute UPDATE", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    fn num_rows<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .num_rows()
                .await
                .map_err(|e| PyErr::new::<pyo3::exceptions::PyValueError, _>(e.to_string()))
        })
    }

    /// Get the schema
    fn schema<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let schema = inner
                .schema()
                .await
                .map_err(|e| PyErr::new::<pyo3::exceptions::PyValueError, _>(e.to_string()))?;

            Python::attach(|py| {
                Py::new(py, super::schema::PySchema::new(schema)).map(|obj| obj.into_any())
            })
        })
    }

    fn commit<'py>(&self, message: &str, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let message = message.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .commit(&message)
                .await
                .map_err(|e| to_py_error_ctx("Failed to commit", e))?;
            Ok(())
        })
    }

    /// Export this bundle as a single ``.tar`` archive at ``tar_path``.
    ///
    /// Setting ``gzip=True`` writes a gzipped tar (``.tar.gz``); the default
    /// is uncompressed so the file can be inspected with `tar -tf` directly.
    #[pyo3(signature = (tar_path, *, gzip=false))]
    fn export_tar<'py>(
        slf: PyRef<'_, Self>,
        tar_path: &str,
        gzip: bool,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let tar_path = tar_path.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .export_tar(&tar_path, gzip)
                .await
                .map_err(|e| to_py_error_ctx("Failed to export tar", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Export this bundle's structure (sources, indexes, views, column ops,
    /// expected schema) to a new empty bundle at ``path`` — no attached data.
    fn export_empty<'py>(
        slf: PyRef<'_, Self>,
        path: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let path = path.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .export_empty(&path)
                .await
                .map_err(|e| to_py_error_ctx("Failed to export empty bundle", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Reset all uncommitted operations, reverting to the last committed state.
    fn reset<'py>(slf: PyRef<'_, Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .reset()
                .await
                .map_err(|e| to_py_error_ctx("Failed to reset", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Undo the last uncommitted operation.
    fn undo<'py>(slf: PyRef<'_, Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .undo()
                .await
                .map_err(|e| to_py_error_ctx("Failed to undo", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    #[pyo3(signature = (verbose=false, analyze=false, format=None, sql=None))]
    fn explain<'py>(
        &self,
        verbose: bool,
        analyze: bool,
        format: Option<&str>,
        sql: Option<&str>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let format_str = format.map(|s| s.to_string());
        let sql_str = sql.map(|s| s.to_string());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let explain_format = match format_str.as_deref() {
                Some("tree") | Some("TREE") => datafusion::logical_expr::ExplainFormat::Tree,
                Some("graphviz") | Some("GRAPHVIZ") => {
                    datafusion::logical_expr::ExplainFormat::Graphviz
                }
                _ => datafusion::logical_expr::ExplainFormat::Indent,
            };
            let stream = inner
                .explain(verbose, analyze, explain_format, sql_str.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to explain", e))?;
            let schema = std::sync::Arc::new(stream.schema().as_ref().clone());
            Python::attach(|py| {
                Py::new(
                    py,
                    super::record_batch_stream::PyRecordBatchStream::new(stream, schema),
                )
                .map_err(to_py_error)
            })
        })
    }

    /// Describe data quality and statistics for specified columns.
    ///
    /// Returns a record batch stream with columns: column, data_type, min, max,
    /// avg, num_nulls, num_not_nulls, top_10_values, top_10_invalid.
    ///
    /// # Arguments
    /// * `columns` - List of column names (str) or tuples of (column_name, expected_type)
    fn describe_data<'py>(
        &self,
        columns: Vec<Py<PyAny>>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        use pyo3::types::{PyString, PyTuple};
        let inner = self.inner.clone();

        // Parse columns: accept strings or (name, type) tuples
        let mut col_specs: Vec<(String, Option<String>)> = Vec::new();
        for col in &columns {
            let col_ref = col.bind(py);
            if let Ok(s) = col_ref.cast::<PyString>() {
                col_specs.push((s.to_string(), None));
            } else if let Ok(t) = col_ref.cast::<PyTuple>() {
                let name = t.get_item(0)?.extract::<String>()?;
                let expected_type = if t.len() > 1 {
                    Some(t.get_item(1)?.extract::<String>()?)
                } else {
                    None
                };
                col_specs.push((name, expected_type));
            } else {
                return Err(pyo3::exceptions::PyTypeError::new_err(
                    "describe_data columns must be strings or (name, type) tuples",
                ));
            }
        }

        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let stream = inner
                .describe_data(col_specs)
                .await
                .map_err(|e| to_py_error_ctx("Failed to describe data", e))?;
            let schema = std::sync::Arc::new(stream.schema().as_ref().clone());
            Python::attach(|py| {
                Py::new(
                    py,
                    super::record_batch_stream::PyRecordBatchStream::new(stream, schema),
                )
                .map_err(to_py_error)
            })
        })
    }

    /// Test an already-imported connector by name.
    ///
    /// Calls discover() then data() and returns a record batch stream with
    /// columns: section, key, value.
    #[pyo3(signature = (name, **kwargs))]
    fn test_connector<'py>(
        &self,
        name: &str,
        kwargs: Option<Bound<'_, pyo3::types::PyDict>>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let name = name.to_string();
        let mut args = std::collections::HashMap::new();
        if let Some(kwargs) = kwargs {
            for (k, v) in kwargs.iter() {
                args.insert(k.extract::<String>()?, v.extract::<String>()?);
            }
        }
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let stream = inner
                .test_connector(&name, args)
                .await
                .map_err(|e| to_py_error_ctx("Failed to test connector", e))?;
            let schema = std::sync::Arc::new(stream.schema().as_ref().clone());
            Python::attach(|py| {
                Py::new(
                    py,
                    super::record_batch_stream::PyRecordBatchStream::new(stream, schema),
                )
                .map_err(to_py_error)
            })
        })
    }

    /// Test a connector inline without importing it first.
    ///
    /// Calls discover() then data() and returns a record batch stream with
    /// columns: section, key, value.
    #[pyo3(signature = (from_, **kwargs))]
    fn test_temp_connector<'py>(
        &self,
        from_: &str,
        kwargs: Option<Bound<'_, pyo3::types::PyDict>>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let from_ = from_.to_string();
        let mut args = std::collections::HashMap::new();
        if let Some(kwargs) = kwargs {
            for (k, v) in kwargs.iter() {
                args.insert(k.extract::<String>()?, v.extract::<String>()?);
            }
        }
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let stream = inner
                .test_temp_connector(&from_, args)
                .await
                .map_err(|e| to_py_error_ctx("Failed to test temp connector", e))?;
            let schema = std::sync::Arc::new(stream.schema().as_ref().clone());
            Python::attach(|py| {
                Py::new(
                    py,
                    super::record_batch_stream::PyRecordBatchStream::new(stream, schema),
                )
                .map_err(to_py_error)
            })
        })
    }

    /// Describe a registered function's metadata.
    ///
    /// Returns a record batch stream with columns: name, kind, input_types,
    /// return_type, runtime, entrypoint, platform, temporary.
    fn describe_function<'py>(&self, name: &str, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        let sql = format!("DESCRIBE FUNCTION {}", name);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let stream = inner
                .query(&sql, vec![], None)
                .await
                .map_err(|e| to_py_error_ctx("Failed to describe function", e))?;
            let schema = std::sync::Arc::new(stream.schema().as_ref().clone());
            Python::attach(|py| {
                Py::new(
                    py,
                    super::record_batch_stream::PyRecordBatchStream::new(stream, schema),
                )
                .map_err(to_py_error)
            })
        })
    }

    #[getter]
    fn version(&self) -> String {
        self.inner.version()
    }

    fn history(&self) -> Vec<PyCommit> {
        self.inner
            .bundle()
            .history()
            .into_iter()
            .map(PyCommit::new)
            .collect()
    }

    #[getter]
    fn url(&self) -> String {
        self.inner.bundle().url().to_string()
    }

    /// Create an index on the specified column(s) for optimized lookups
    ///
    /// # Arguments
    /// * `column` - Column name (str) or list of column names (list[str])
    /// * `index_type` - Index type: "btree" or "text"
    /// * `args` - Optional index-specific arguments (e.g., {"tokenizer": "en_stem"} for text indexes)
    /// * `name` - Optional index name (for text indexes). If not provided, auto-generated as idx_{columns}
    ///
    /// # Example
    /// ```python
    /// # BTree index
    /// c = await c.create_index("id", "btree")
    ///
    /// # Text index — single column, auto-named "idx_description"
    /// c = await c.create_index("description", "text")
    ///
    /// # Text index — multiple columns, auto-named "idx_title_description"
    /// c = await c.create_index(["title", "description"], "text")
    ///
    /// # Text index — explicit name
    /// c = await c.create_index(["title", "description"], "text", name="product_search")
    ///
    /// # Text index — with tokenizer
    /// c = await c.create_index("content", "text", args={"tokenizer": "en_stem"})
    /// ```
    #[pyo3(signature = (columns, index_type, args=None, name=None))]
    fn create_index<'py>(
        slf: PyRef<'_, Self>,
        columns: &Bound<'py, PyAny>,
        index_type: &str,
        args: Option<HashMap<String, String>>,
        name: Option<String>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        use pyo3::exceptions::PyValueError;

        let inner = slf.inner.clone();

        // Accept either a single string or a list of strings
        let columns: Vec<String> = if let Ok(s) = columns.extract::<String>() {
            vec![s]
        } else if let Ok(list) = columns.extract::<Vec<String>>() {
            list
        } else {
            return Err(PyValueError::new_err(
                "columns must be a string or list of strings",
            ));
        };

        // Build the IndexType
        let mut configured_type = bundlebase_index::IndexType::from_str(index_type)
            .map_err(|e| PyValueError::new_err(e.to_string()))?;

        // Apply args (e.g., tokenizer)
        configured_type = configured_type
            .with_args(&args.unwrap_or_default())
            .map_err(|e| PyValueError::new_err(e.to_string()))?;

        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let col_refs: Vec<&str> = columns.iter().map(|s| s.as_str()).collect();
            inner
                .create_index(&col_refs, configured_type, name.as_deref())
                .await
                .map_err(|e| to_py_error_ctx("Failed to create index", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Rebuild an index on the specified column
    fn rebuild_index<'py>(
        slf: PyRef<'_, Self>,
        column: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let column = column.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .rebuild_index(&column)
                .await
                .map_err(|e| to_py_error_ctx("Failed to rebuild index", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Drop an index on the specified column
    fn drop_index<'py>(
        slf: PyRef<'_, Self>,
        column: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let column = column.to_string();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .drop_index(&column)
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop index", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Reindex - create or update index files for columns that are missing them
    ///
    /// This method ensures all blocks have index files for columns that have been
    /// defined as indexed. It checks existing indexes to avoid redundant work and
    /// continues with other columns if one fails (logs warnings).
    fn reindex<'py>(slf: PyRef<'_, Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .reindex()
                .await
                .map_err(|e| to_py_error_ctx("Failed to reindex", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Cache the committed manifests in a replay checkpoint (does not commit pending changes)
    fn checkpoint<'py>(slf: PyRef<'_, Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .checkpoint()
                .await
                .map_err(|e| to_py_error_ctx("Failed to create checkpoint", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Delete all checkpoint files except the one in use
    fn checkpoint_prune<'py>(slf: PyRef<'_, Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .checkpoint_prune()
                .await
                .map_err(|e| to_py_error_ctx("Failed to prune checkpoints", e))?;
            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    fn ctx<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let ctx = inner.bundle().ctx();

            Python::attach(|py| {
                Py::new(py, super::session_context::PySessionContext::new(ctx))
                    .map(|obj| obj.into_any())
            })
        })
    }

    /// Get the bundle status showing uncommitted changes.
    fn status(&self) -> PyBundleStatus {
        PyBundleStatus::from_rust(&self.inner.status())
    }

    /// Create a view from a SQL statement
    ///
    /// # Arguments
    /// * `name` - The name of the view
    /// * `sql` - SQL query that defines the view (e.g., "SELECT * FROM bundle WHERE age > 21")
    ///
    /// # Returns
    /// The BundleBuilder for the created view
    fn create_view<'py>(
        slf: PyRef<'_, Self>,
        name: &str,
        sql: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let name = name.to_string();
        let sql = sql.to_string();

        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let view_builder = inner
                .create_view(&name, &sql)
                .await
                .map_err(|e| to_py_error_ctx("Failed to create view", e))?;

            Python::attach(|py| {
                Py::new(
                    py,
                    PyBundleBuilder {
                        inner: view_builder,
                    },
                )
                .map_err(to_py_error)
            })
        })
    }

    /// Rename an existing view
    fn rename_view<'py>(
        slf: PyRef<'_, Self>,
        old_name: &str,
        new_name: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let old_name = old_name.to_string();
        let new_name = new_name.to_string();

        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .rename_view(old_name.as_str(), new_name.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to rename view", e))?;

            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Drop an existing view
    fn drop_view<'py>(
        slf: PyRef<'_, Self>,
        view_name: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let view_name = view_name.to_string();

        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .drop_view(view_name.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop view", e))?;

            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Drop an existing join
    fn drop_join<'py>(
        slf: PyRef<'_, Self>,
        join_name: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let join_name = join_name.to_string();

        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .drop_join(join_name.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to drop join", e))?;

            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Rename an existing join
    fn rename_join<'py>(
        slf: PyRef<'_, Self>,
        old_name: &str,
        new_name: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let old_name = old_name.to_string();
        let new_name = new_name.to_string();

        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            inner
                .rename_join(old_name.as_str(), new_name.as_str())
                .await
                .map_err(|e| to_py_error_ctx("Failed to rename join", e))?;

            Python::attach(|py| Py::new(py, PyBundleBuilder { inner }).map_err(to_py_error))
        })
    }

    /// Open a view by name or ID, returning a read-only Bundle
    fn view<'py>(
        slf: PyRef<'_, Self>,
        identifier: &str,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = slf.inner.clone();
        let identifier = identifier.to_string();

        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let bundle = inner
                .view(&identifier)
                .await
                .map_err(|e| to_py_error_ctx("Failed to open view", e))?;

            Python::attach(|py| {
                Py::new(py, super::bundle::PyBundle::new(bundle)).map_err(to_py_error)
            })
        })
    }

    fn views(&self) -> HashMap<String, String> {
        self.inner
            .views()
            .into_iter()
            .map(|(id, name)| (id.to_string(), name))
            .collect()
    }

    /// Execute SQL or a Bundlebase command using the normal command dispatcher.
    #[pyo3(signature = (sql, params=None))]
    fn execute<'py>(
        &self,
        sql: String,
        params: Option<Vec<Py<PyAny>>>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        super::semantic::execute(py, self.inner.clone() as Arc<dyn BundleFacade>, sql, params)
    }

    /// Project the current native metadata as a validated Apache Ossie dict.
    fn semantic_model<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        super::semantic::semantic_model(py, self.inner.clone() as Arc<dyn BundleFacade>)
    }

    /// Export the shared semantic projection to a .json, .yaml, or .yml path.
    fn export_semantic_model<'py>(
        &self,
        path: String,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        super::semantic::export_semantic_model(
            py,
            self.inner.clone() as Arc<dyn BundleFacade>,
            path,
        )
    }

    /// Named metrics defined on the bundle, in name order, as
    /// `{"name", "expression", "description"}` dicts. Expressions use the
    /// columns' current names.
    fn metrics(&self) -> Vec<HashMap<String, Option<String>>> {
        super::semantic::metrics(self.inner.as_ref())
    }

    /// Column descriptions (from `describe_column`) as `{column_name: description}`.
    fn column_descriptions(&self) -> HashMap<String, String> {
        super::semantic::column_descriptions(self.inner.as_ref())
    }

    /// Evaluate a named metric, optionally grouped by dimension columns.
    /// Returns a stream of rows (one column per dimension plus the metric).
    #[pyo3(signature = (name, dimensions=None, limit=None))]
    fn compute_metric<'py>(
        &self,
        name: String,
        dimensions: Option<Vec<String>>,
        limit: Option<usize>,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        super::semantic::compute_metric(
            py,
            self.inner.clone() as Arc<dyn BundleFacade>,
            name,
            dimensions.unwrap_or_default(),
            limit,
        )
    }

    /// Profile every column in one scan: null/distinct counts and, for text
    /// columns, a suggested cast when every value parses as a number or date.
    fn data_quality<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        super::semantic::data_quality(py, self.inner.clone() as Arc<dyn BundleFacade>)
    }

    fn operations(&self) -> Vec<super::operation::PyOperation> {
        self.inner
            .bundle()
            .operations()
            .iter()
            .map(|op| super::operation::PyOperation::new(op.clone()))
            .collect()
    }

    /// Verify the integrity of all files in the bundle by checking SHA256 hashes.
    ///
    /// # Arguments
    /// * `update_versions` - If true and hash matches but version changed, add UpdateVersionOp
    ///   to update stored version metadata. Defaults to false.
    ///
    /// Returns VerificationResults with details for each file verified.
    #[pyo3(signature = (update_versions=false))]
    fn verify_data<'py>(
        &self,
        update_versions: bool,
        py: Python<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inner = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let results = inner.verify_data(update_versions).await.map_err(|e| {
                PyErr::new::<pyo3::exceptions::PyValueError, _>(format!(
                    "Failed to verify data: {}",
                    e
                ))
            })?;
            Python::attach(|py| {
                Py::new(py, super::bundle::PyVerificationResults::from(&results)).map_err(|e| {
                    PyErr::new::<pyo3::exceptions::PyRuntimeError, _>(format!(
                        "Failed to create verification results: {}",
                        e
                    ))
                })
            })
        })
    }
}

impl PyBundleBuilder {
    pub fn new(inner: Arc<BundleBuilder>) -> Self {
        PyBundleBuilder { inner }
    }
}
