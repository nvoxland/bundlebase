"""Type stubs for bundlebase module."""

import pyarrow

from typing import Any, AsyncIterator, Callable, Dict, List, Optional, Tuple, Union

__version__: str

class BundleConfig:
    """Configuration for container storage and cloud providers.

    Not directly constructible — returned by the ``config()`` method on bundles and builders.
    """

    def set(self, scope: str, key: str, value: str) -> None:
        """Set a configuration value.

        Args:
            scope: Scope (e.g., "s3", "s3/bucket", "system").
            key: Configuration key.
            value: Configuration value
        """
        ...

def create(path: str = ..., config: Optional[Dict[str, Any]] = None) -> "CreateChain":
    """
    Create a new Bundle with fluent chaining support.

    Returns an awaitable chain that can queue operations before execution.

    Args:
        path: Optional path for bundle storage
        config: Optional configuration dict for cloud storage settings

    Returns:
        CreateChain that can be chained with operations

    Example:
        c = await (create(path)
                  .attach("data.parquet")
                  .drop_column("unwanted"))
    """
    ...

async def open(path: str, config: Optional[Dict[str, Any]] = None) -> PyBundle:
    """
    Load a bundle definition from a saved file.

    Args:
        path: Path to the saved bundle file (YAML format)
        config: Optional configuration dict for cloud storage settings

    Returns:
        A PyBundle with the loaded operations (read-only)

    Raises:
        ValueError: If the file cannot be loaded
    """
    ...

async def upgrade_bundle(path: str, config: Optional[Dict[str, Any]] = None) -> None:
    """
    Upgrade a bundle's format version to the current bundlebase version.

    Use this when opening a bundle fails due to a version mismatch.
    Writes a new commit directly without opening the bundle.

    Args:
        path: Path or URL to the bundle to upgrade
        config: Optional configuration dict for cloud storage settings

    Raises:
        ValueError: If the bundle cannot be found or upgraded
    """
    ...

class PyBundle:
    """
    Read-only Bundle class for data processing operations.

    Provides a lazy evaluation pipeline for loading, transforming, and querying data
    from various sources using Apache Arrow and DataFusion.

    Note: This class is read-only. Use PyBundleBuilder for mutations.
    """

    async def schema(self) -> "PySchema":
        """
        Get the current schema of the bundle.

        Returns:
            PySchema object representing the current column structure
        """
        ...

    async def num_rows(self) -> int:
        """
        Get the number of rows in the bundle.

        Returns:
            Number of rows based on the attached data sources
        """
        ...

    async def query(
        self,
        sql: str,
        params: Optional[List[Any]] = None,
        hard_limit: Optional[int] = None,
    ) -> "QueryResult":
        """
        Execute a SQL query and return a streaming result.

        Args:
            sql: SQL query string (e.g., "SELECT * FROM bundle LIMIT 10")
            params: Optional list of parameters for parameterized queries
            hard_limit: Optional maximum number of rows to return

        Returns:
            QueryResult wrapping the result stream (to_pandas/to_polars/
            to_dict/stream_batches)

        Example:
            result = await c.query("SELECT * FROM bundle WHERE id > $1", [100])
            df = await result.to_pandas()
        """
        ...

    @property
    def version(self) -> str:
        """
        Get the version of the underlying data.

        Returns:
            Version string
        """
        ...

    @property
    def name(self) -> Optional[str]:
        """
        Get the bundle name.

        Returns:
            Bundle name or None if not set
        """
        ...

    @property
    def description(self) -> Optional[str]:
        """
        Get the bundle description.

        Returns:
            Bundle description or None if not set
        """
        ...

    async def explain(
        self,
        verbose: bool = False,
        analyze: bool = False,
        format: Optional[str] = None,
        sql: Optional[str] = None,
    ) -> "PyRecordBatchStream":
        """
        Get the query execution plan as a stream.

        Generates and returns the logical and physical query plan that DataFusion
        will use to execute the operation pipeline.

        Args:
            verbose: If True, show more detailed plan information
            analyze: If True, run the plan and show actual execution statistics
            format: Output format - "indent" (default), "tree", or "graphviz"
            sql: Optional SQL statement to explain instead of the bundle's dataframe

        Returns:
            RecordBatchStream with plan_type and plan columns

        Raises:
            ValueError: If plan generation fails

        Example:
            stream = await bundle.explain()
            batch = await stream.next()  # Contains plan_type and plan columns
        """
        ...

    async def to_pandas(self) -> Any:
        """
        Convert the bundle's data to a pandas DataFrame.

        Returns:
            pandas.DataFrame with the results

        Raises:
            ImportError: If pandas is not installed
            ValueError: If query execution fails (an empty result returns an
                empty DataFrame)

        Example:
            df = await bundle.to_pandas()
        """
        ...

    async def to_polars(self) -> Any:
        """
        Convert the bundle's data to a Polars DataFrame.

        Returns:
            polars.DataFrame with the results

        Raises:
            ImportError: If polars is not installed
            ValueError: If query execution fails (an empty result returns an
                empty DataFrame)

        Example:
            df = await bundle.to_polars()
        """
        ...

    async def to_numpy(self) -> Dict[str, Any]:
        """
        Convert the bundle's data to a dictionary of numpy arrays.

        Returns:
            Dictionary mapping column names to numpy arrays

        Raises:
            ImportError: If numpy is not installed
            ValueError: If conversion fails or bundle has no data

        Example:
            arrays = await bundle.to_numpy()
        """
        ...

    async def to_dict(self) -> Dict[str, List[Any]]:
        """
        Convert the bundle's data to a dictionary of lists.

        Returns:
            Dictionary mapping column names to lists of values

        Raises:
            ValueError: If conversion fails or bundle has no data

        Example:
            data = await bundle.to_dict()
        """
        ...

    async def as_pyarrow(self) -> Any:
        """
        Execute the operation pipeline and return raw PyArrow RecordBatch results.

        Returns:
            List of PyArrow RecordBatch objects containing the query results

        Raises:
            ValueError: If query execution fails

        Note:
            This is a lower-level method. For most use cases, prefer:
            - to_pandas() for pandas DataFrames
            - to_polars() for Polars DataFrames
            - to_dict() for dictionaries of lists
        """
        ...

    def extend(self, data_dir: str) -> "ExtendChain":
        """
        Extend this bundle to a new directory with chainable operations.

        Creates an BundleBuilder in the specified directory, copying
        the existing bundle's state and allowing new operations to be chained.

        Args:
            data_dir: Path to the new directory for the extended bundle

        Returns:
            ExtendChain that can be chained with operations

        Example:
            c = await bundlebase.open(path)
            extended = await c.extend(new_path).attach("data.parquet").drop_column("col")
        """
        ...

    async def import_temp_function(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
    ) -> str:
        """
        Load a temporary SQL function (not persisted).

        Types and kind are auto-detected from the function's manifest
        (``bundlebase_metadata()``).

        Args:
            name: Dotted function name (e.g., "acme.double_val")
            from_: Runtime and logic string (e.g., "python::mod:func")
            platform: Platform in os/arch format (default "*/*")

        Returns:
            Confirmation message
        """
        ...

    async def generate_report(self, id: str, output: str, no_branding: bool = False) -> str:
        """
        Generate a PDF from a stored report template.

        Args:
            id: Report identifier
            output: Output PDF path (must end in .pdf)
            no_branding: Disable 'Created by Bundlebase' footer

        Returns:
            Success message
        """
        ...


    @property
    def id(self) -> str:
        """Unique identifier of the bundle."""
        ...

    @property
    def url(self) -> str:
        """URL of the bundle's storage location."""
        ...

    async def arrow_reader(self) -> "pyarrow.RecordBatchReader":
        """Create a fresh synchronous, single-use Arrow reader."""
        ...

    async def as_pyarrow_stream(self) -> "PyRecordBatchStream":
        """Stream the bundle's data as pyarrow RecordBatches."""
        ...

    async def ctx(self) -> "PySessionContext":
        """DataFusion session context for direct SQL access."""
        ...

    def describe_data(self, columns: Any) -> Any:
        """Profile column statistics; returns an awaitable QueryResult."""
        ...

    async def describe_function(self, name: str) -> Any:
        """Describe a registered function."""
        ...

    async def drop_temp_function(self, name: str, platform: Optional[str] = None) -> str:
        """Remove a session-only function."""
        ...

    async def export_tar(self, tar_path: str, *, gzip: bool = False) -> None:
        """Export the bundle as a single .tar (or .tar.gz) archive."""
        ...

    def history(self) -> List[Any]:
        """Commit history of the bundle."""
        ...

    async def semantic_model(self) -> Dict[str, Any]:
        """Validated Ossie projection of current native metadata."""
        ...

    async def export_semantic_model(self, path: str) -> None:
        """Export the projection to a JSON/YAML file."""
        ...

    async def execute(self, sql: str, params: Optional[List[Any]] = ...) -> "QueryResult":
        """Execute SQL or a Bundlebase command using the normal dispatcher."""
        ...

    def metrics(self) -> List[Dict[str, Optional[str]]]:
        """Named metrics as ``{"name", "expression", "description"}`` dicts (current column names)."""
        ...

    def column_descriptions(self) -> Dict[str, str]:
        """Column descriptions as ``{column_name: description}``."""
        ...

    async def compute_metric(
        self, name: str, dimensions: Optional[List[str]] = None, limit: Optional[int] = None
    ) -> "QueryResult":
        """Evaluate a named metric, optionally grouped by dimension columns."""
        ...

    async def data_quality(self) -> Dict[str, Any]:
        """Per-column null/distinct counts and suggested casts: ``{"total_rows", "columns"}``."""
        ...

    def operations(self) -> List[Any]:
        """Operations recorded in the bundle definition."""
        ...

    def test_connector(self, name: str, **kwargs: Any) -> Any:
        """Test a configured connector; returns an awaitable QueryResult."""
        ...

    def test_temp_connector(self, from_: str, **kwargs: Any) -> Any:
        """Test a connector definition without importing it."""
        ...

    async def view(self, identifier: str) -> "PyBundle":
        """Open a named view of this bundle."""
        ...

    def views(self) -> Dict[str, str]:
        """Mapping of view id to view name."""
        ...

    async def import_temp_connector(self, name: str, from_: str, platform: str = "*/*") -> str:
        """Load a connector for this session only (not persisted)."""
        ...

    async def drop_temp_connector(self, name: str, platform: Optional[str] = None) -> str:
        """Remove a session-only connector."""
        ...

    async def set_config(self, scope: str, key: str, value: str) -> str:
        """Set a configuration value."""
        ...

    async def verify_data(self) -> Any:
        """Verify attached data matches recorded versions."""
        ...


class PyChange:
    """Information about a logical, user-level change."""

    @property
    def id(self) -> str:
        """Unique identifier for the change."""
        ...

    @property
    def description(self) -> str:
        """Human-readable description of what operations were performed."""
        ...

    @property
    def operation_count(self) -> int:
        """Number of individual operations in this change."""
        ...


class PyBundleStatus:
    """Bundle status showing uncommitted changes."""

    @property
    def changes(self) -> List["PyChange"]:
        """The changes that represent changes since creation/extension."""
        ...


    @property
    def total_operations(self) -> int:
        """Total number of individual operations across all changes."""
        ...

    def is_empty(self) -> bool:
        """Check if there are any uncommitted changes."""
        ...


class FetchedSource:
    """Per-source-location record for a fetch action (add or replace).

    Note: this is *not* one record per bundle block. With ``MIN BATCH``,
    multiple source locations can collapse into one batch block — every
    original source location still gets its own ``FetchedSource`` entry.
    """

    @property
    def attach_location(self) -> str:
        """On-disk path of the bundle block this source was attached to.
        Multiple ``FetchedSource`` entries can share the same value when
        batching merged them into one block."""
        ...

    @property
    def source_location(self) -> str:
        """Connector-reported source location identifier."""
        ...


class FetchResults:
    """Results from fetching a single source.

    Contains the source identity and per-source-location records for every
    add / replace / remove action. The list lengths are *upper bounds* on
    the resulting block delta — `MIN BATCH` may merge several added/replaced
    source locations into a single bundle block.
    """

    @property
    def connector(self) -> str:
        """Connector name (e.g., "remote_dir", "web_scrape")."""
        ...

    @property
    def source_id(self) -> str:
        """Stable identifier for this source — pass to ``DESCRIBE SOURCE`` for
        full configuration."""
        ...

    @property
    def pack(self) -> str:
        """Pack name ("base" or join name)."""
        ...

    @property
    def added(self) -> List[FetchedSource]:
        """Source locations newly added by this fetch (one entry per
        ``DiscoveredLocation``)."""
        ...

    @property
    def replaced(self) -> List[FetchedSource]:
        """Source locations whose content changed and was re-attached."""
        ...

    @property
    def removed(self) -> List[str]:
        """Source locations no longer reported by the connector and detached."""
        ...

    def total_count(self) -> int:
        """Total number of actions (added + replaced + removed source
        locations)."""
        ...

    def is_empty(self) -> bool:
        """Check if there were any changes."""
        ...


class PyBundleBuilder:
    """
    Mutable Bundle class for data processing operations.

    Provides a lazy evaluation pipeline for loading, transforming, and querying data
    from various sources using Apache Arrow and DataFusion. Supports fluent operation
    chaining with a single await.

    All mutation methods return an OperationChain that queues operations and can be
    awaited to execute them sequentially.

    Example:
        c = await (await bundlebase.create(path)
                  .attach("data.parquet")
                  .drop_column("unwanted")
                  .rename_column("old_name", "new_name"))
    """

    def status(self) -> "PyBundleStatus":
        """
        Get the bundle status showing uncommitted changes.

        Returns:
            PyBundleStatus object with information about all uncommitted operations

        Example:
            status = bundle.status()
            print(status)  # Shows all changes
            for change in status.changes:
                print(f"Operation: {change.description}")
        """
        ...

    async def schema(self) -> "PySchema":
        """
        Get the current schema of the bundle.

        Returns:
            PySchema object representing the current column structure
        """
        ...

    async def num_rows(self) -> int:
        """
        Get the number of rows in the bundle.

        Returns:
            Number of rows based on the attached data sources
        """
        ...

    async def query(
        self,
        sql: str,
        params: Optional[List[Any]] = None,
        hard_limit: Optional[int] = None,
    ) -> "QueryResult":
        """
        Execute a SQL query and return a streaming result.

        Args:
            sql: SQL query string (e.g., "SELECT * FROM bundle LIMIT 10")
            params: Optional list of parameters for parameterized queries
            hard_limit: Optional maximum number of rows to return

        Returns:
            QueryResult wrapping the result stream (to_pandas/to_polars/
            to_dict/stream_batches)

        Example:
            result = await c.query("SELECT * FROM bundle WHERE id > $1", [100])
            df = await result.to_pandas()
        """
        ...

    @property
    def version(self) -> str:
        """
        Get the version of the underlying data.

        Returns:
            Version string
        """
        ...

    @property
    def name(self) -> Optional[str]:
        """
        Get the bundle name.

        Returns:
            Bundle name or None if not set
        """
        ...

    @property
    def description(self) -> Optional[str]:
        """
        Get the bundle description.

        Returns:
            Bundle description or None if not set
        """
        ...

    def import_function(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
    ) -> "OperationChain":
        """
        Load a named SQL function (persisted).

        Types and kind are auto-detected from the function's manifest.

        Args:
            name: Dotted function name (e.g., "acme.double_val") or wildcard (e.g., "acme.*")
            from_: Runtime and logic string (e.g., "python::mod:func")
            platform: Platform in os/arch format (default "*/*")

        Returns:
            OperationChain for fluent chaining
        """
        ...

    def import_temp_function(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
    ) -> "OperationChain":
        """
        Load a temporary SQL function (not persisted).

        Types and kind are auto-detected from the function's manifest.

        Args:
            name: Dotted function name (e.g., "acme.double_val")
            from_: Runtime and logic string (e.g., "python::mod:func")
            platform: Platform in os/arch format (default "*/*")

        Returns:
            OperationChain for fluent chaining
        """
        ...

    def rename_function(self, old_name: str, new_name: str) -> "OperationChain":
        """
        Rename a function to a new dotted name.

        Renames all entries, deregisters old UDFs, and re-registers under the new name.

        Args:
            old_name: Current function name (e.g., "acme.double_val")
            new_name: New function name (e.g., "acme.double_val_v2")

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.rename_function("acme.double_val", "acme.double_val_v2")
        """
        ...

    def drop_function(
        self,
        name: str,
        platform: Optional[str] = None,
        input_types: Optional[List[str]] = None,
    ) -> "OperationChain":
        """
        Drop a function.

        Args:
            name: The dotted function name (e.g., "acme.double_val")
            platform: Optional platform filter. None drops entire function.
            input_types: Optional list of Arrow type names to drop a specific overload.
                If None, drops all overloads.

        Returns:
            OperationChain for fluent chaining
        """
        ...

    def drop_report(self, id: str) -> "OperationChain":
        """
        Remove a stored report.

        Args:
            id: Report identifier

        Returns:
            OperationChain for fluent chaining
        """
        ...

    def import_connector(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
        *,
        src: Optional[str] = None,
    ) -> "OperationChain":
        """
        Load a named connector with logic (persisted).

        Args:
            name: Dot-separated connector name (e.g., "acme.weather")
            from_: Runtime and logic string (e.g., "python::mod:Class")
            platform: Docker-style platform string (default: "*/*")

        Returns:
            OperationChain for fluent chaining
        """
        ...

    def import_temp_connector(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
    ) -> "OperationChain":
        """
        Load a temporary connector with runtime-only logic (not persisted).

        Args:
            name: Dot-separated connector name (e.g., "acme.weather")
            from_: Runtime and logic string (e.g., "python::mod:Class")
            platform: Docker-style platform string (default: "*/*")

        Returns:
            OperationChain for fluent chaining
        """
        ...

    def rename_connector(self, old_name: str, new_name: str) -> "OperationChain":
        """
        Rename a connector to a new dotted name.

        Renames all entries and updates sources referencing the old connector name.

        Args:
            old_name: Current connector name (e.g., "acme.weather")
            new_name: New connector name (e.g., "acme.weather_v2")

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.rename_connector("acme.weather", "acme.weather_v2")
        """
        ...

    def drop_connector(
        self,
        name: str,
        platform: Optional[str] = None,
    ) -> "OperationChain":
        """
        Drop a connector. Without a platform, removes the entire definition.
        With a platform, removes only the logic for that platform.

        Args:
            name: The dotted connector name (e.g., "acme.weather")
            platform: Optional platform filter (e.g., "linux/amd64"). None drops entire connector.

        Returns:
            OperationChain for fluent chaining
        """
        ...

    def drop_temp_connector(
        self,
        name: str,
        platform: Optional[str] = None,
    ) -> "OperationChain":
        """
        Drop runtime-only connector (session-only, no operation created).

        Args:
            name: The dotted connector name (e.g., "acme.weather")
            platform: Optional platform filter. None drops all.

        Returns:
            OperationChain for fluent chaining
        """
        ...

    def attach(self, location: str, pack: str = "base") -> "OperationChain":
        """
        Attach data from a file location.

        Queues an attach operation that will be executed when the chain is awaited.
        Supports CSV, TSV, JSONL (newline-delimited JSON), and Parquet files.

        Args:
            location: Data file location (e.g., "data.csv", "data.parquet")
            pack: Pack to attach to - "base" for the base pack, or a join name for joined data

        Returns:
            OperationChain for fluent chaining

        Raises:
            ValueError: If the location is invalid or data cannot be loaded

        Example:
            c = await c.attach("data.parquet")
            c = await c.attach("extra_users.csv", pack="users")  # attach to a join
        """
        ...

    def detach_block(self, location: str) -> "OperationChain":
        """
        Detach a data block from the bundle by its location.

        Removes a previously attached block from the bundle. The block is
        identified by its location (URL).

        Args:
            location: The location (URL) of the block to detach

        Returns:
            OperationChain for fluent chaining

        Raises:
            ValueError: If no block exists at the specified location

        Example:
            c = await c.detach_block("s3://bucket/data.parquet")
        """
        ...

    def replace_block(self, old_location: str, new_location: str) -> "OperationChain":
        """
        Replace a block's data location in the bundle.

        Changes where a block's data is read from without changing the block's
        identity. Useful when data files are moved to a new location.

        Args:
            old_location: The current location (URL) of the block
            new_location: The new location (URL) to read data from

        Returns:
            OperationChain for fluent chaining

        Raises:
            ValueError: If no block exists at the old location

        Example:
            c = await c.replace_block(
                "s3://old-bucket/data.parquet",
                "s3://new-bucket/data.parquet"
            )
        """
        ...

    def add_column(self, name: str, expression: str) -> "OperationChain":
        """
        Queue an add_column operation.

        Adds a computed column to the bundle using a SQL expression.

        Args:
            name: Name for the new column
            expression: SQL expression to compute the column value

        Returns:
            OperationChain for fluent chaining

        Raises:
            ValueError: If the column already exists

        Example:
            c = await c.add_column("full_name", "first_name || ' ' || last_name")
        """
        ...

    def cast_column(self, name: str, new_type: str) -> "OperationChain":
        """
        Queue a cast_column operation.

        Casts a column to a different data type.

        Args:
            name: Name of the column to cast
            new_type: Target type (e.g., "integer", "float", "string")

        Returns:
            OperationChain for fluent chaining

        Raises:
            ValueError: If the column doesn't exist

        Example:
            c = await c.cast_column("price", "integer")
        """
        ...

    def drop_column(self, name: str) -> "OperationChain":
        """
        Queue a drop_column operation.

        Args:
            name: Name of the column to remove

        Returns:
            OperationChain for fluent chaining

        Raises:
            ValueError: If the column doesn't exist

        Example:
            c = await c.drop_column("unwanted_col")
        """
        ...

    def normalize_column_names(self) -> "OperationChain":
        """
        Queue a normalize_column_names operation.

        Converts all column names to lowercase+underscore identifiers
        that work without quoting in SQL.

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.normalize_column_names()
        """
        ...

    def rename_column(self, old_name: str, new_name: str) -> "OperationChain":
        """
        Queue a rename_column operation.

        Args:
            old_name: Current column name
            new_name: New column name

        Returns:
            OperationChain for fluent chaining

        Raises:
            ValueError: If the column doesn't exist

        Example:
            c = await c.rename_column("old_name", "new_name")
        """
        ...

    def set_name(self, name: str) -> "OperationChain":
        """
        Queue a set_name operation.

        Args:
            name: Bundle name

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.set_name("My Bundle")
        """
        ...

    def describe_column(self, name: str, description: str) -> "OperationChain":
        """
        Queue a describe_column operation.

        Args:
            name: Column to describe
            description: What the column means (surfaced to agents and BI tools)
        """
        ...

    def apply_semantic_model(self, document: Dict[str, Any], replace: bool = ...) -> "OperationChain":
        """Apply a document as granular native metadata edits."""
        ...

    def import_semantic_model(self, path: str, replace: bool = ...) -> "OperationChain":
        """Import an Ossie JSON/YAML document."""
        ...

    async def preview_semantic_model(self, document: Dict[str, Any], replace: bool = ...) -> List[Any]:
        """Preview ordinary operations without mutating the bundle."""
        ...

    def set_column_label(self, name: str, label: Optional[str] = ...) -> "OperationChain":
        """Set or clear a column's label."""
        ...

    def set_metric_expression(self, name: str, expression: str) -> "OperationChain":
        """Change only a metric expression."""
        ...

    def set_metric_description(self, name: str, description: Optional[str] = ...) -> "OperationChain":
        """Set or clear only a metric description."""
        ...

    def set_ai_context(self, target: str, context: Any = ..., *, name: Optional[str] = ..., member: Optional[str] = ...) -> "OperationChain":
        """Set or clear AI context on model/dataset/column/metric."""
        ...

    def define_metric(self, name: str, expression: str, description: Optional[str] = ...) -> "OperationChain":
        """
        Queue a define_metric operation.

        Args:
            name: Metric name (e.g. "total_revenue")
            expression: Aggregate SQL expression (e.g. "SUM(amount)")
            description: Optional human/agent-readable description
        """
        ...

    def drop_metric(self, name: str) -> "OperationChain":
        """Queue a drop_metric operation (a no-op if the metric was never defined)."""
        ...

    def set_description(self, description: str) -> "OperationChain":
        """
        Queue a set_description operation.

        Args:
            description: Bundle description

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.set_description("A description")
        """
        ...

    def save_config(self, scope: str, key: str, value: str) -> "OperationChain":
        """
        Queue a save_config operation.

        Args:
            scope: Scope (e.g., "s3", "s3/bucket", "system")
            key: Configuration key
            value: Configuration value

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.save_config("s3", "region", "us-west-2")
            c = await c.save_config("s3/test-bucket", "endpoint", "http://localhost:9000")
        """
        ...

    def set_config(self, scope: str, key: str, value: str) -> "OperationChain":
        """
        Queue a set_config operation (runtime-only, highest priority).

        Unlike save_config, this does not persist the value to the bundle manifest.
        It only affects the current session. Takes precedence over all other config sources.

        Args:
            scope: Scope (e.g., "s3", "s3/bucket", "system").
            key: Configuration key.
            value: Configuration value

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.set_config("s3", "region", "us-west-2")
            c = await c.set_config("s3/test-bucket", "endpoint", "http://localhost:9000")
        """
        ...

    def filter(self, query: str, params: Optional[List[Any]] = None) -> "OperationChain":
        """
        Queue a filter operation.

        Args:
            query: SQL SELECT query (e.g., "SELECT * FROM bundle WHERE salary > $1")
            params: Optional list of parameters for parameterized queries

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.filter("SELECT * FROM bundle WHERE salary > $1", [50000])
        """
        ...


    def join(self, name: str, expression: str, location: Optional[str] = None, join_type: Optional[str] = None) -> "OperationChain":
        """
        Queue a join operation.

        Args:
            name: Name for the joined data (used to reference in expressions)
            expression: Join condition expression
            location: Optional data file location to join with (can attach data later)
            join_type: Type of join ("Inner", "Left", "Right", "Full")

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.join("users", 'bundle.id = users.user_id', "users.csv")
            c = await c.join("regions", 'bundle.country = regions.country')  # attach data later
        """
        ...

    def drop_join(self, join_name: str) -> "OperationChain":
        """
        Drop an existing join.

        Args:
            join_name: Name of the join to drop

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.drop_join("customers")
        """
        ...

    def drop_view(self, view_name: str) -> "OperationChain":
        """
        Drop an existing view.

        Args:
            view_name: Name of the view to drop

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.drop_view("active_users")
        """
        ...

    def create_report(self, id: str, name: str, description: str, content: str) -> "OperationChain":
        """
        Create or replace a stored report template.

        Args:
            id: Unique identifier (alphanumeric, _, -)
            name: Human-readable name
            description: Description of the report
            content: Markdown content with bundlebase fenced blocks
        """
        ...

    async def generate_report(self, id: str, output: str, no_branding: bool = False) -> str:
        """
        Generate a PDF from a stored report template.

        Args:
            id: Report identifier
            output: Output PDF path (must end in .pdf)
            no_branding: Disable 'Created by Bundlebase' footer

        Returns:
            Success message
        """
        ...

    def drop_index(self, column: str) -> "OperationChain":
        """
        Drop an index from a column.

        Args:
            column: Name of the column whose index to drop

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.drop_index("user_id")
        """
        ...

    def rename_view(self, old_name: str, new_name: str) -> "OperationChain":
        """
        Rename an existing view.

        Args:
            old_name: Current view name
            new_name: New view name

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.rename_view("old_view", "new_view")
        """
        ...

    def rename_join(self, old_name: str, new_name: str) -> "OperationChain":
        """
        Rename an existing join.

        Args:
            old_name: Current join name
            new_name: New join name

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.rename_join("old_join", "new_join")
        """
        ...

    def reset(self) -> "OperationChain":
        """
        Reset all uncommitted changes.

        Reverts the bundle to its last committed state, discarding all
        uncommitted operations.

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.reset()
        """
        ...

    def undo(self) -> "OperationChain":
        """
        Undo the last uncommitted change.

        Removes the most recent uncommitted operation from the bundle.

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.undo()
        """
        ...

    def create_view(self, name: str, sql: str, params: Optional[List[Any]] = None) -> "OperationChain":
        """
        Create a named view from a SQL query.

        Args:
            name: Name for the view
            sql: SQL query defining the view
            params: Optional list of parameters for parameterized queries

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.create_view("active_users", "SELECT * FROM bundle WHERE active = true")
        """
        ...

    def create_index(
        self,
        columns: Union[str, List[str]],
        index_type: str,
        args: Optional[Dict[str, str]] = None,
        name: Optional[str] = None
    ) -> "OperationChain":
        """
        Create an index on one or more columns.

        Args:
            columns: Column name (str) or list of column names (list[str])
            index_type: Index type - "column" or "text"
            args: Optional index-specific arguments (e.g., {"tokenizer": "en_stem"})
            name: Optional index name (for text indexes). Auto-generated if not provided.

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.create_index("user_id", "btree")
            c = await c.create_index("description", "text")
            c = await c.create_index(["title", "description"], "text")
            c = await c.create_index(["title", "description"], "text", name="product_search")
        """
        ...

    def rebuild_index(self, column: str) -> "OperationChain":
        """
        Rebuild an index on a column.

        Args:
            column: Name of the column whose index to rebuild

        Returns:
            OperationChain for fluent chaining

        Example:
            c = await c.rebuild_index("user_id")
        """
        ...

    def create_source(self, connector: str, args: Optional[Dict[str, str]] = None, pack: str = "base", *, fetch: bool = True) -> "OperationChain":
        """
        Create a data source for a pack.

        Queues an operation to define a source from which files can be
        automatically attached via fetch().

        Args:
            connector: Connector name. Available connectors:

                "remote_dir" - List files from a local or cloud directory:
                    - "url" (required): Directory URL (e.g., "s3://bucket/data/", "file:///path/to/data/")
                    - "patterns" (optional): Comma-separated glob patterns (e.g., "**/*.parquet,**/*.csv")
                    - "copy" (optional): "true" to copy files into bundle (default), "false" to reference in place

                "ftp_directory" - List files from a remote FTP directory:
                    - "url" (required): FTP URL (e.g., "ftp://user:pass@ftp.example.com:21/path/to/data")
                    - "patterns" (optional): Comma-separated glob patterns (defaults to "**/*")
                    Supports anonymous FTP (just omit user/pass), custom ports, and authenticated access.
                    Note: Files are always copied into the bundle (remote files cannot be directly referenced)

                "sftp_directory" - List files from a remote directory via SFTP:
                    - "url" (required): SFTP URL (e.g., "sftp://user@host:22/path/to/data")
                    - "key_path" (required): Path to SSH private key file (e.g., "~/.ssh/id_rsa")
                    - "patterns" (optional): Comma-separated glob patterns (defaults to "**/*")
                    Note: Files are always copied into the bundle (remote files cannot be directly referenced)

            args: Connector-specific configuration arguments as described above.
            pack: Which pack to define the source for:
                - "base" (default): The base pack
                - A join name: A joined pack by its join name

        Returns:
            OperationChain for fluent chaining

        Examples:
            # Local/cloud directory (base pack)
            c = await c.create_source("remote_dir", {"url": "s3://bucket/data/", "patterns": "**/*.parquet"})

            # FTP directory (anonymous)
            c = await c.create_source("ftp_directory", {"url": "ftp://ftp.example.com/pub/data/"})

            # FTP directory (authenticated)
            c = await c.create_source("ftp_directory", {"url": "ftp://user:pass@ftp.example.com/data/"})

            # Remote directory via SFTP
            c = await c.create_source("sftp_directory", {"url": "sftp://user@host/data/", "key_path": "~/.ssh/id_rsa"})

            # Define source for a joined pack
            c = await c.create_source("remote_dir", {"url": "s3://bucket/customers/"}, pack="customers")
        """
        ...

    async def fetch(self, pack: str, mode: str) -> List[FetchResults]:
        """
        Fetch data from sources for a pack.

        Compares files in the pack's sources with already-attached files and
        auto-attaches any new files found.

        Args:
            pack: Which pack to fetch sources for (e.g. "base" or a join name)
            mode: Sync mode: "add", "update", or "sync".
                - "add": Only attach new files
                - "update": Add new files and replace changed files
                - "sync": Add new, replace changed, and remove deleted files

        Returns:
            List of FetchResults, one for each source in the pack.
            Each result lists the source locations that were added, modified,
            or removed (one entry per `DiscoveredLocation` — not per bundle
            block, since `MIN BATCH` may merge several into one).

        Example:
            results = await c.fetch("base", "add")
            for result in results:
                print(f"{result.connector}: {len(result.added)} added")
        """
        ...

    async def fetch_all(self, mode: str) -> List[FetchResults]:
        """
        Fetch data from all defined sources.

        Compares files in each source with already-attached files and
        auto-attaches any new files found.

        Args:
            mode: Sync mode: "add", "update", or "sync".
                - "add": Only attach new files
                - "update": Add new files and replace changed files
                - "sync": Add new, replace changed, and remove deleted files

        Returns:
            List of FetchResults, one for each source across all packs.
            Includes results for sources with no changes (empty results).

        Example:
            results = await c.fetch_all("add")
            for result in results:
                print(f"{result.connector}: {result.total_count()} changes")
        """
        ...

    async def commit(self, message: str) -> None:
        """
        Commit the current state of the bundle.

        Args:
            message: Commit message describing the changes

        Raises:
            ValueError: If commit fails
        """
        ...

    async def reindex(self) -> "PyBundleBuilder":
        """
        Create indexes for columns that don't have them yet.

        Iterates through all defined indexes and creates index files for any blocks
        that don't have indexes yet. This is useful after attaching new data or
        recovering from partial index creation failures.

        Returns:
            The bundle after reindexing

        Raises:
            ValueError: If reindexing fails
        """
        ...

    async def checkpoint(self) -> "PyBundleBuilder":
        """
        Cache the committed manifests in a replay checkpoint.

        Does not commit pending changes or add an operation to history.

        Returns:
            The bundle after creating the checkpoint

        Raises:
            ValueError: If the bundle has no commits or creation fails
        """
        ...

    async def checkpoint_prune(self) -> "PyBundleBuilder":
        """
        Delete all checkpoint files except the one in use.

        Manifests and data files are never deleted.

        Returns:
            The bundle after pruning

        Raises:
            ValueError: If pruning fails
        """
        ...

    async def explain(
        self,
        verbose: bool = False,
        analyze: bool = False,
        format: Optional[str] = None,
        sql: Optional[str] = None,
    ) -> "PyRecordBatchStream":
        """
        Get the query execution plan as a stream.

        Generates and returns the logical and physical query plan that DataFusion
        will use to execute the operation pipeline.

        Args:
            verbose: If True, show more detailed plan information
            analyze: If True, run the plan and show actual execution statistics
            format: Output format - "indent" (default), "tree", or "graphviz"
            sql: Optional SQL statement to explain instead of the bundle's dataframe

        Returns:
            RecordBatchStream with plan_type and plan columns

        Raises:
            ValueError: If plan generation fails

        Example:
            stream = await bundle.explain()
            batch = await stream.next()  # Contains plan_type and plan columns
        """
        ...

    async def to_pandas(self) -> Any:
        """
        Convert the bundle's data to a pandas DataFrame.

        Returns:
            pandas.DataFrame with the results

        Raises:
            ImportError: If pandas is not installed
            ValueError: If query execution fails (an empty result returns an
                empty DataFrame)

        Example:
            df = await bundle.to_pandas()
        """
        ...

    async def to_polars(self) -> Any:
        """
        Convert the bundle's data to a Polars DataFrame.

        Returns:
            polars.DataFrame with the results

        Raises:
            ImportError: If polars is not installed
            ValueError: If query execution fails (an empty result returns an
                empty DataFrame)

        Example:
            df = await bundle.to_polars()
        """
        ...

    async def to_numpy(self) -> Dict[str, Any]:
        """
        Convert the bundle's data to a dictionary of numpy arrays.

        Returns:
            Dictionary mapping column names to numpy arrays

        Raises:
            ImportError: If numpy is not installed
            ValueError: If conversion fails or bundle has no data

        Example:
            arrays = await bundle.to_numpy()
        """
        ...

    async def to_dict(self) -> Dict[str, List[Any]]:
        """
        Convert the bundle's data to a dictionary of lists.

        Returns:
            Dictionary mapping column names to lists of values

        Raises:
            ValueError: If conversion fails or bundle has no data

        Example:
            data = await bundle.to_dict()
        """
        ...

    async def as_pyarrow(self) -> Any:
        """
        Execute the operation pipeline and return raw PyArrow RecordBatch results.

        Returns:
            List of PyArrow RecordBatch objects containing the query results

        Raises:
            ValueError: If query execution fails

        Note:
            This is a lower-level method. For most use cases, prefer:
            - to_pandas() for pandas DataFrames
            - to_polars() for Polars DataFrames
            - to_dict() for dictionaries of lists
        """
        ...


    @property
    def id(self) -> str:
        """Unique identifier of the bundle."""
        ...

    @property
    def url(self) -> str:
        """URL of the bundle's storage location."""
        ...

    async def arrow_reader(self) -> "pyarrow.RecordBatchReader":
        """Create a fresh synchronous, single-use Arrow reader."""
        ...

    async def as_pyarrow_stream(self) -> "PyRecordBatchStream":
        """Stream the bundle's data as pyarrow RecordBatches."""
        ...

    async def ctx(self) -> "PySessionContext":
        """DataFusion session context for direct SQL access."""
        ...

    def describe_data(self, columns: Any) -> Any:
        """Profile column statistics; returns an awaitable QueryResult."""
        ...

    async def describe_function(self, name: str) -> Any:
        """Describe a registered function."""
        ...

    async def drop_temp_function(self, name: str, platform: Optional[str] = None) -> str:
        """Remove a session-only function."""
        ...

    async def export_tar(self, tar_path: str, *, gzip: bool = False) -> "PyBundleBuilder":
        """Export the bundle as a single .tar (or .tar.gz) archive."""
        ...

    def history(self) -> List[Any]:
        """Commit history of the bundle."""
        ...

    async def semantic_model(self) -> Dict[str, Any]:
        """Validated Ossie projection of current native metadata."""
        ...

    async def export_semantic_model(self, path: str) -> None:
        """Export the projection to a JSON/YAML file."""
        ...

    async def execute(self, sql: str, params: Optional[List[Any]] = ...) -> "QueryResult":
        """Execute SQL or a Bundlebase command using the normal dispatcher."""
        ...

    def metrics(self) -> List[Dict[str, Optional[str]]]:
        """Named metrics as ``{"name", "expression", "description"}`` dicts (current column names)."""
        ...

    def column_descriptions(self) -> Dict[str, str]:
        """Column descriptions as ``{column_name: description}``."""
        ...

    async def compute_metric(
        self, name: str, dimensions: Optional[List[str]] = None, limit: Optional[int] = None
    ) -> "QueryResult":
        """Evaluate a named metric, optionally grouped by dimension columns."""
        ...

    async def data_quality(self) -> Dict[str, Any]:
        """Per-column null/distinct counts and suggested casts: ``{"total_rows", "columns"}``."""
        ...

    def operations(self) -> List[Any]:
        """Operations recorded in the bundle definition."""
        ...

    def test_connector(self, name: str, **kwargs: Any) -> Any:
        """Test a configured connector; returns an awaitable QueryResult."""
        ...

    def test_temp_connector(self, from_: str, **kwargs: Any) -> Any:
        """Test a connector definition without importing it."""
        ...

    async def view(self, identifier: str) -> "PyBundle":
        """Open a named view of this bundle."""
        ...

    def views(self) -> Dict[str, str]:
        """Mapping of view id to view name."""
        ...

    def update(self, set_where: str) -> "OperationChain":
        """Queue an UPDATE ``SET ... WHERE ...`` operation."""
        ...

    def delete(self, where_clause: str) -> "OperationChain":
        """Queue a DELETE for rows matching the WHERE clause."""
        ...

    def always_delete(self, where_clause: str) -> "OperationChain":
        """Queue a persistent delete rule re-applied to newly attached data."""
        ...

    def always_update(self, set_where: str) -> "OperationChain":
        """Queue a persistent update rule re-applied to newly attached data."""
        ...

    def drop_always_delete(self, where_clause: Optional[str] = None) -> "OperationChain":
        """Remove an always-delete rule."""
        ...

    def drop_always_update(self, rule_text: Optional[str] = None) -> "OperationChain":
        """Remove an always-update rule."""
        ...

    async def extend(self, data_dir: Optional[str] = None) -> "PyBundleBuilder":
        """Create a new builder layered on this bundle's committed state."""
        ...

    async def export_empty(self, path: str) -> "PyBundleBuilder":
        """Export the bundle definition without data files."""
        ...

    async def verify_data(self, update_versions: bool = False) -> Any:
        """Verify attached data matches recorded versions."""
        ...


class OperationChain:
    """
    Awaitable operation chain for fluent Bundle API.

    Allows chaining multiple mutation operations with a single await:

        c = await (c.attach("data.parquet")
                  .drop_column("unwanted")
                  .rename_column("old_name", "new_name"))

    All chained methods return self for continued chaining, and the entire
    chain executes sequentially when awaited.
    """

    def attach(self, location: str, pack: str = "base") -> "OperationChain":
        """Queue an attach operation."""
        ...

    def detach_block(self, location: str) -> "OperationChain":
        """Queue a detach_block operation."""
        ...

    def replace_block(self, old_location: str, new_location: str) -> "OperationChain":
        """Queue a replace_block operation."""
        ...

    def add_column(self, name: str, expression: str) -> "OperationChain":
        """Queue an add_column operation."""
        ...

    def cast_column(self, name: str, new_type: str) -> "OperationChain":
        """Queue a cast_column operation."""
        ...

    def drop_column(self, name: str) -> "OperationChain":
        """Queue a drop_column operation."""
        ...

    def describe_column(self, name: str, description: str) -> "OperationChain":
        """Queue a describe_column operation."""
        ...

    def normalize_column_names(self) -> "OperationChain":
        """Queue a normalize_column_names operation."""
        ...

    def rename_column(self, old_name: str, new_name: str) -> "OperationChain":
        """Queue a rename_column operation."""
        ...

    def filter(self, query: str, params: Optional[List[Any]] = None) -> "OperationChain":
        """Queue a filter operation."""
        ...

    def join(self, name: str, expression: str, location: Optional[str] = None, join_type: Optional[str] = None) -> "OperationChain":
        """Queue a join operation."""
        ...

    def drop_join(self, join_name: str) -> "OperationChain":
        """Queue a drop_join operation."""
        ...

    def drop_view(self, view_name: str) -> "OperationChain":
        """Queue a drop_view operation."""
        ...

    def drop_index(self, column: str) -> "OperationChain":
        """Queue a drop_index operation."""
        ...

    def create_report(self, id: str, name: str, description: str, content: str) -> "OperationChain":
        """Queue a create_report operation."""
        ...

    def drop_report(self, id: str) -> "OperationChain":
        """Queue a drop_report operation."""
        ...

    def drop_function(
        self,
        name: str,
        platform: Optional[str] = None,
        input_types: Optional[List[str]] = None,
    ) -> "OperationChain":
        """Queue a drop_function operation."""
        ...

    def rename_function(self, old_name: str, new_name: str) -> "OperationChain":
        """Queue a rename_function operation."""
        ...

    def rename_connector(self, old_name: str, new_name: str) -> "OperationChain":
        """Queue a rename_connector operation."""
        ...

    def import_temp_function(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
    ) -> "OperationChain":
        """Queue a import_temp_function operation."""
        ...


    def set_name(self, name: str) -> "OperationChain":
        """Queue a set_name operation."""
        ...

    def set_description(self, description: str) -> "OperationChain":
        """Queue a set_description operation."""
        ...

    async def arrow_reader(self) -> "pyarrow.RecordBatchReader":
        """Execute queued operations and return a fresh Arrow reader."""
        ...

    async def semantic_model(self) -> Dict[str, Any]:
        """Validated Ossie projection of current native metadata."""
        ...

    async def export_semantic_model(self, path: str) -> None:
        """Export the projection to a JSON/YAML file."""
        ...

    async def execute(self, sql: str, params: Optional[List[Any]] = ...) -> "QueryResult":
        """Execute SQL or a Bundlebase command using the normal dispatcher."""
        ...

    def apply_semantic_model(self, document: Dict[str, Any], replace: bool = ...) -> "OperationChain":
        """Apply a document as granular native metadata edits."""
        ...

    def import_semantic_model(self, path: str, replace: bool = ...) -> "OperationChain":
        """Import an Ossie JSON/YAML document."""
        ...

    async def preview_semantic_model(self, document: Dict[str, Any], replace: bool = ...) -> List[Any]:
        """Preview ordinary operations without mutating the bundle."""
        ...

    def set_column_label(self, name: str, label: Optional[str] = ...) -> "OperationChain":
        """Set or clear a column's label."""
        ...

    def set_metric_expression(self, name: str, expression: str) -> "OperationChain":
        """Change only a metric expression."""
        ...

    def set_metric_description(self, name: str, description: Optional[str] = ...) -> "OperationChain":
        """Set or clear only a metric description."""
        ...

    def set_ai_context(self, target: str, context: Any = ..., *, name: Optional[str] = ..., member: Optional[str] = ...) -> "OperationChain":
        """Set or clear AI context on model/dataset/column/metric."""
        ...

    def define_metric(self, name: str, expression: str, description: Optional[str] = ...) -> "OperationChain":
        """Queue a define_metric operation."""
        ...

    def drop_metric(self, name: str) -> "OperationChain":
        """Queue a drop_metric operation (a no-op if the metric was never defined)."""
        ...

    def save_config(self, scope: str, key: str, value: str) -> "OperationChain":
        """Queue a save_config operation."""
        ...

    def set_config(self, scope: str, key: str, value: str) -> "OperationChain":
        """Queue a set_config operation (runtime-only, highest priority)."""
        ...

    def import_function(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
    ) -> "OperationChain":
        """Queue a import_function operation."""
        ...

    def create_source(self, connector: str, args: Optional[Dict[str, str]] = None, pack: str = "base", *, fetch: bool = True) -> "OperationChain":
        """Queue a create_source operation."""
        ...

    def rename_view(self, old_name: str, new_name: str) -> "OperationChain":
        """Queue a rename_view operation."""
        ...

    def rename_join(self, old_name: str, new_name: str) -> "OperationChain":
        """Queue a rename_join operation."""
        ...

    def reset(self) -> "OperationChain":
        """Queue a reset operation."""
        ...

    def undo(self) -> "OperationChain":
        """Queue an undo operation."""
        ...

    def create_view(self, name: str, sql: str, params: Optional[List[Any]] = None) -> "OperationChain":
        """Queue a create_view operation."""
        ...

    def create_index(
        self,
        columns: Union[str, List[str]],
        index_type: str,
        args: Optional[Dict[str, str]] = None,
        name: Optional[str] = None
    ) -> "OperationChain":
        """Queue a create_index operation."""
        ...

    def rebuild_index(self, column: str) -> "OperationChain":
        """Queue a rebuild_index operation."""
        ...


class CreateChain:
    """
    Awaitable chain for fluent creation and chaining in one go.

    Handles the special case of creating a bundle first, then chaining operations.
    Unlike OperationChain, this starts without a bundle and creates one first.

    Example:
        c = await (create(path)
                  .attach("data.parquet")
                  .drop_column("unwanted"))
    """

    def attach(self, location: str, pack: str = "base") -> "CreateChain":
        """Queue an attach operation."""
        ...

    def detach_block(self, location: str) -> "CreateChain":
        """Queue a detach_block operation."""
        ...

    def replace_block(self, old_location: str, new_location: str) -> "CreateChain":
        """Queue a replace_block operation."""
        ...

    def add_column(self, name: str, expression: str) -> "CreateChain":
        """Queue an add_column operation."""
        ...

    def cast_column(self, name: str, new_type: str) -> "CreateChain":
        """Queue a cast_column operation."""
        ...

    def drop_column(self, name: str) -> "CreateChain":
        """Queue a drop_column operation."""
        ...

    def describe_column(self, name: str, description: str) -> "CreateChain":
        """Queue a describe_column operation."""
        ...

    def normalize_column_names(self) -> "CreateChain":
        """Queue a normalize_column_names operation."""
        ...

    def rename_column(self, old_name: str, new_name: str) -> "CreateChain":
        """Queue a rename_column operation."""
        ...

    def filter(self, query: str, params: Optional[List[Any]] = None) -> "CreateChain":
        """Queue a filter operation."""
        ...

    def join(self, name: str, expression: str, location: Optional[str] = None, join_type: Optional[str] = None) -> "CreateChain":
        """Queue a join operation."""
        ...

    def drop_join(self, join_name: str) -> "CreateChain":
        """Queue a drop_join operation."""
        ...

    def drop_view(self, view_name: str) -> "CreateChain":
        """Queue a drop_view operation."""
        ...

    def drop_index(self, column: str) -> "CreateChain":
        """Queue a drop_index operation."""
        ...

    def create_report(self, id: str, name: str, description: str, content: str) -> "CreateChain":
        """Queue a create_report operation."""
        ...

    def drop_report(self, id: str) -> "CreateChain":
        """Queue a drop_report operation."""
        ...

    def drop_function(
        self,
        name: str,
        platform: Optional[str] = None,
        input_types: Optional[List[str]] = None,
    ) -> "CreateChain":
        """Queue a drop_function operation."""
        ...

    def rename_function(self, old_name: str, new_name: str) -> "CreateChain":
        """Queue a rename_function operation."""
        ...

    def rename_connector(self, old_name: str, new_name: str) -> "CreateChain":
        """Queue a rename_connector operation."""
        ...

    def import_temp_function(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
    ) -> "CreateChain":
        """Queue a import_temp_function operation."""
        ...


    def set_name(self, name: str) -> "CreateChain":
        """Queue a set_name operation."""
        ...

    def set_description(self, description: str) -> "CreateChain":
        """Queue a set_description operation."""
        ...

    async def arrow_reader(self) -> "pyarrow.RecordBatchReader":
        """Execute queued operations and return a fresh Arrow reader."""
        ...

    async def semantic_model(self) -> Dict[str, Any]:
        """Validated Ossie projection of current native metadata."""
        ...

    async def export_semantic_model(self, path: str) -> None:
        """Export the projection to a JSON/YAML file."""
        ...

    async def execute(self, sql: str, params: Optional[List[Any]] = ...) -> "QueryResult":
        """Execute SQL or a Bundlebase command using the normal dispatcher."""
        ...

    def apply_semantic_model(self, document: Dict[str, Any], replace: bool = ...) -> "CreateChain":
        """Apply a document as granular native metadata edits."""
        ...

    def import_semantic_model(self, path: str, replace: bool = ...) -> "CreateChain":
        """Import an Ossie JSON/YAML document."""
        ...

    async def preview_semantic_model(self, document: Dict[str, Any], replace: bool = ...) -> List[Any]:
        """Preview ordinary operations without mutating the bundle."""
        ...

    def set_column_label(self, name: str, label: Optional[str] = ...) -> "CreateChain":
        """Set or clear a column's label."""
        ...

    def set_metric_expression(self, name: str, expression: str) -> "CreateChain":
        """Change only a metric expression."""
        ...

    def set_metric_description(self, name: str, description: Optional[str] = ...) -> "CreateChain":
        """Set or clear only a metric description."""
        ...

    def set_ai_context(self, target: str, context: Any = ..., *, name: Optional[str] = ..., member: Optional[str] = ...) -> "CreateChain":
        """Set or clear AI context on model/dataset/column/metric."""
        ...

    def define_metric(self, name: str, expression: str, description: Optional[str] = ...) -> "CreateChain":
        """Queue a define_metric operation."""
        ...

    def drop_metric(self, name: str) -> "CreateChain":
        """Queue a drop_metric operation (a no-op if the metric was never defined)."""
        ...

    def save_config(self, scope: str, key: str, value: str) -> "CreateChain":
        """Queue a save_config operation."""
        ...

    def set_config(self, scope: str, key: str, value: str) -> "CreateChain":
        """Queue a set_config operation (runtime-only, highest priority)."""
        ...

    def import_function(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
    ) -> "CreateChain":
        """Queue a import_function operation."""
        ...

    def create_source(self, connector: str, args: Optional[Dict[str, str]] = None, pack: str = "base", *, fetch: bool = True) -> "CreateChain":
        """Queue a create_source operation."""
        ...

    def rename_view(self, old_name: str, new_name: str) -> "CreateChain":
        """Queue a rename_view operation."""
        ...

    def rename_join(self, old_name: str, new_name: str) -> "CreateChain":
        """Queue a rename_join operation."""
        ...

    def reset(self) -> "CreateChain":
        """Queue a reset operation."""
        ...

    def undo(self) -> "CreateChain":
        """Queue an undo operation."""
        ...

    def create_view(self, name: str, sql: str, params: Optional[List[Any]] = None) -> "CreateChain":
        """Queue a create_view operation."""
        ...

    def create_index(
        self,
        columns: Union[str, List[str]],
        index_type: str,
        args: Optional[Dict[str, str]] = None,
        name: Optional[str] = None
    ) -> "CreateChain":
        """Queue a create_index operation."""
        ...

    def rebuild_index(self, column: str) -> "CreateChain":
        """Queue a rebuild_index operation."""
        ...


class ExtendChain:
    """
    Awaitable chain for extending an existing bundle to a new directory.

    Handles the special case of extending an existing bundle, then chaining operations.
    Unlike OperationChain, extend() is synchronous and returns immediately, allowing
    chaining to begin without awaiting first.

    Example:
        c = await bundlebase.open(path)
        extended = await c.extend(new_path).attach("data.parquet").drop_column("unwanted")
    """

    def attach(self, location: str, pack: str = "base") -> "ExtendChain":
        """Queue an attach operation."""
        ...

    def detach_block(self, location: str) -> "ExtendChain":
        """Queue a detach_block operation."""
        ...

    def replace_block(self, old_location: str, new_location: str) -> "ExtendChain":
        """Queue a replace_block operation."""
        ...

    def add_column(self, name: str, expression: str) -> "ExtendChain":
        """Queue an add_column operation."""
        ...

    def cast_column(self, name: str, new_type: str) -> "ExtendChain":
        """Queue a cast_column operation."""
        ...

    def drop_column(self, name: str) -> "ExtendChain":
        """Queue a drop_column operation."""
        ...

    def describe_column(self, name: str, description: str) -> "ExtendChain":
        """Queue a describe_column operation."""
        ...

    def normalize_column_names(self) -> "ExtendChain":
        """Queue a normalize_column_names operation."""
        ...

    def rename_column(self, old_name: str, new_name: str) -> "ExtendChain":
        """Queue a rename_column operation."""
        ...

    def filter(self, query: str, params: Optional[List[Any]] = None) -> "ExtendChain":
        """Queue a filter operation."""
        ...

    def join(self, name: str, expression: str, location: Optional[str] = None, join_type: Optional[str] = None) -> "ExtendChain":
        """Queue a join operation."""
        ...

    def drop_join(self, join_name: str) -> "ExtendChain":
        """Queue a drop_join operation."""
        ...

    def drop_view(self, view_name: str) -> "ExtendChain":
        """Queue a drop_view operation."""
        ...

    def drop_index(self, column: str) -> "ExtendChain":
        """Queue a drop_index operation."""
        ...

    def create_report(self, id: str, name: str, description: str, content: str) -> "ExtendChain":
        """Queue a create_report operation."""
        ...

    def drop_report(self, id: str) -> "ExtendChain":
        """Queue a drop_report operation."""
        ...

    def drop_function(
        self,
        name: str,
        platform: Optional[str] = None,
        input_types: Optional[List[str]] = None,
    ) -> "ExtendChain":
        """Queue a drop_function operation."""
        ...

    def rename_function(self, old_name: str, new_name: str) -> "ExtendChain":
        """Queue a rename_function operation."""
        ...

    def rename_connector(self, old_name: str, new_name: str) -> "ExtendChain":
        """Queue a rename_connector operation."""
        ...

    def import_temp_function(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
    ) -> "ExtendChain":
        """Queue a import_temp_function operation."""
        ...


    def set_name(self, name: str) -> "ExtendChain":
        """Queue a set_name operation."""
        ...

    def set_description(self, description: str) -> "ExtendChain":
        """Queue a set_description operation."""
        ...

    async def arrow_reader(self) -> "pyarrow.RecordBatchReader":
        """Execute queued operations and return a fresh Arrow reader."""
        ...

    async def semantic_model(self) -> Dict[str, Any]:
        """Validated Ossie projection of current native metadata."""
        ...

    async def export_semantic_model(self, path: str) -> None:
        """Export the projection to a JSON/YAML file."""
        ...

    async def execute(self, sql: str, params: Optional[List[Any]] = ...) -> "QueryResult":
        """Execute SQL or a Bundlebase command using the normal dispatcher."""
        ...

    def apply_semantic_model(self, document: Dict[str, Any], replace: bool = ...) -> "ExtendChain":
        """Apply a document as granular native metadata edits."""
        ...

    def import_semantic_model(self, path: str, replace: bool = ...) -> "ExtendChain":
        """Import an Ossie JSON/YAML document."""
        ...

    async def preview_semantic_model(self, document: Dict[str, Any], replace: bool = ...) -> List[Any]:
        """Preview ordinary operations without mutating the bundle."""
        ...

    def set_column_label(self, name: str, label: Optional[str] = ...) -> "ExtendChain":
        """Set or clear a column's label."""
        ...

    def set_metric_expression(self, name: str, expression: str) -> "ExtendChain":
        """Change only a metric expression."""
        ...

    def set_metric_description(self, name: str, description: Optional[str] = ...) -> "ExtendChain":
        """Set or clear only a metric description."""
        ...

    def set_ai_context(self, target: str, context: Any = ..., *, name: Optional[str] = ..., member: Optional[str] = ...) -> "ExtendChain":
        """Set or clear AI context on model/dataset/column/metric."""
        ...

    def define_metric(self, name: str, expression: str, description: Optional[str] = ...) -> "ExtendChain":
        """Queue a define_metric operation."""
        ...

    def drop_metric(self, name: str) -> "ExtendChain":
        """Queue a drop_metric operation (a no-op if the metric was never defined)."""
        ...

    def save_config(self, scope: str, key: str, value: str) -> "ExtendChain":
        """Queue a save_config operation."""
        ...

    def set_config(self, scope: str, key: str, value: str) -> "ExtendChain":
        """Queue a set_config operation (runtime-only, highest priority)."""
        ...

    def import_function(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
    ) -> "ExtendChain":
        """Queue a import_function operation."""
        ...

    def create_source(self, connector: str, args: Optional[Dict[str, str]] = None, pack: str = "base", *, fetch: bool = True) -> "ExtendChain":
        """Queue a create_source operation."""
        ...

    def rename_view(self, old_name: str, new_name: str) -> "ExtendChain":
        """Queue a rename_view operation."""
        ...

    def rename_join(self, old_name: str, new_name: str) -> "ExtendChain":
        """Queue a rename_join operation."""
        ...

    def reset(self) -> "ExtendChain":
        """Queue a reset operation."""
        ...

    def undo(self) -> "ExtendChain":
        """Queue an undo operation."""
        ...

    def create_view(self, name: str, sql: str, params: Optional[List[Any]] = None) -> "ExtendChain":
        """Queue a create_view operation."""
        ...

    def create_index(
        self,
        columns: Union[str, List[str]],
        index_type: str,
        args: Optional[Dict[str, str]] = None,
        name: Optional[str] = None
    ) -> "ExtendChain":
        """Queue a create_index operation."""
        ...

    def rebuild_index(self, column: str) -> "ExtendChain":
        """Queue a rebuild_index operation."""
        ...


class PySchema:
    """Schema information for a bundle."""

    def to_pyarrow(self) -> "pyarrow.Schema":
        """Export Arrow field types, nullability, and metadata."""
        ...

    @property
    def fields(self) -> List["PySchemaField"]:
        """
        Get the list of schema fields.

        Returns:
            List of PySchemaField objects
        """
        ...

    def field(self, name: str) -> "PySchemaField":
        """
        Get a specific field by name.

        Args:
            name: Field name to retrieve

        Returns:
            PySchemaField object for the specified field

        Raises:
            ValueError: If field with the given name doesn't exist

        Example:
            field = schema.field("id")
            assert field.data_type == pa.int32()
        """
        ...

    def __len__(self) -> int:
        """Get the number of fields in the schema."""
        ...

    def is_empty(self) -> bool:
        """Check if the schema is empty."""
        ...

    def __str__(self) -> str:
        """Get string representation of the schema."""
        ...


class PySchemaField:
    """Information about a single schema field."""

    @property
    def name(self) -> str:
        """Get the field name."""
        ...

    @property
    def data_type(self) -> Any:
        """
        Get the field's Arrow data type.

        Returns:
            PyArrow DataType object (e.g., pa.int32(), pa.utf8())
        """
        ...

    @property
    def nullable(self) -> bool:
        """Check if the field is nullable."""
        ...

    def __str__(self) -> str:
        """Get string representation of the field."""
        ...

class QueryResult:
    """Streaming query result returned by ``query()``. Consume ONCE via one
    of the converters; a second consumption raises RuntimeError."""

    async def to_pandas(self) -> Any:
        """Collect the result into a pandas DataFrame."""
        ...

    async def arrow_reader(self) -> "pyarrow.RecordBatchReader":
        """Transfer this result to a synchronous, single-use Arrow reader."""
        ...

    async def to_polars(self) -> Any:
        """Collect the result into a polars DataFrame."""
        ...

    async def to_dict(self) -> Dict[str, list]:
        """Collect the result into a dict of column lists."""
        ...

    def stream_batches(self) -> AsyncIterator[Any]:
        """Yield pyarrow RecordBatches one at a time (bounded memory)."""
        ...


class PyRecordBatchStream:
    """Stream of pyarrow RecordBatches produced by query()."""

    async def next_batch(self) -> Optional[Any]:
        """Return the next pyarrow RecordBatch, or None when exhausted."""
        ...

    def arrow_reader(self) -> "pyarrow.RecordBatchReader":
        """Transfer remaining batches to a synchronous Arrow reader."""
        ...

    async def collect_all(self) -> List[Any]:
        """Collect all remaining batches (defeats streaming; small data only)."""
        ...

    @property
    def schema(self) -> "PySchema":
        """Schema of the result stream."""
        ...

    async def is_empty(self) -> bool:
        """True if the stream has no more batches."""
        ...


class PySessionContext:
    """DataFusion session context returned by ``ctx()``."""

    async def sql(self, query: str) -> List[Any]:
        """Execute SQL against registered tables; returns pyarrow RecordBatches."""
        ...


__all__ = [
    "create",
    "open",
    "PyBundle",
    "PyBundleBuilder",
    "PyChange",
    "PyBundleStatus",
    "PySchema",
    "PySchemaField",
    "OperationChain",
    "CreateChain",
]
