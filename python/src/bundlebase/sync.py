"""Synchronous API for Bundle.

Provides a pandas-like synchronous interface for Bundle operations
without requiring explicit async/await syntax. Works seamlessly in both
Python scripts and Jupyter notebooks.

Example:
    >>> import bundlebase.sync as bb
    >>>
    >>> # Create and process data without async/await
    >>> c = bb.create()
    >>> c.attach("data.parquet")
    >>> c.filter("SELECT * FROM bundle WHERE salary > 50000")
    >>> df = c.to_pandas()

For Jupyter notebooks, install with:
    poetry install -E jupyter
"""

from typing import Any, Dict, List, Optional, TYPE_CHECKING, Iterator, Tuple, Union

from bundlebase._loop_manager import EventLoopManager
from bundlebase.chain import _ORIGINAL_METHODS

if TYPE_CHECKING:
    from bundlebase import FetchResults
    import pyarrow as pa

# Global event loop manager (singleton)
_loop_manager = EventLoopManager()


class ExplainResult:
    """Formatted query execution plan result."""

    def __init__(self, rows):
        self._rows = rows  # list of (plan_type, plan) tuples

    def __str__(self):
        parts = []
        for plan_type, plan in self._rows:
            parts.append(f"== {plan_type} ==")
            parts.append(plan)
        return "\n".join(parts)

    def __repr__(self):
        return self.__str__()


class SyncQueryResult:
    """Synchronous wrapper for QueryResult.

    Wraps the async QueryResult to provide synchronous conversion methods.

    Example:
        >>> result = c.query("SELECT * FROM bundle LIMIT 10")
        >>> df = result.to_pandas()
    """

    def __init__(self, async_result: Any) -> None:
        """Initialize with an async QueryResult.

        Args:
            async_result: The underlying async QueryResult
        """
        self._async = async_result

    def __str__(self) -> str:
        """Return a pretty-printed table representation of the query results."""
        try:
            df = self.to_pandas()
            return str(df)
        except ImportError:
            pass
        try:
            df = self.to_polars()
            return str(df)
        except ImportError:
            pass
        return str(self.to_dict())

    def __repr__(self) -> str:
        return self.__str__()

    def to_pandas(self) -> Any:
        """Convert query results to pandas DataFrame."""
        return _loop_manager.run_sync(self._async.to_pandas())

    def to_polars(self) -> Any:
        """Convert query results to Polars DataFrame."""
        return _loop_manager.run_sync(self._async.to_polars())

    def to_pyarrow(self) -> Any:
        """Convert query results to a pyarrow.Table.

        Streams every batch from the underlying query and concatenates them
        into a single Table. For very large results that don't fit in
        memory, prefer ``stream_batches()``.
        """
        return _loop_manager.run_sync(self._async._collect_table())

    def to_dict(self) -> Dict[str, List[Any]]:
        """Convert query results to dict of lists."""
        return _loop_manager.run_sync(self._async.to_dict())

    def arrow_reader(self) -> "pa.RecordBatchReader":
        """Transfer this result to a synchronous, single-use Arrow reader."""
        return _loop_manager.run_sync(self._async.arrow_reader())

    def stream_batches(self) -> Iterator["pa.RecordBatch"]:
        """Stream batches synchronously, one at a time.

        Drives the underlying async iterator one ``__anext__`` per yield,
        so memory stays bounded by a single batch (plus whatever the
        consumer holds onto). True incremental streaming — not a
        collect-then-yield wrapper.
        """
        async_iter = self._async.stream_batches().__aiter__()

        async def _next_batch():
            try:
                return (False, await async_iter.__anext__())
            except StopAsyncIteration:
                return (True, None)

        while True:
            done, batch = _loop_manager.run_sync(_next_batch())
            if done:
                return
            yield batch


def _call_original_method(async_bundle: Any, method_name: str, *args: Any, **kwargs: Any) -> Any:
    """Call the original unwrapped method on an async bundle.

    Gets the original method from _ORIGINAL_METHODS (registered before wrapping)
    and returns a coroutine that will call it.

    Args:
        async_bundle: The async bundle to call the method on
        method_name: Name of the method to call
        *args: Positional arguments for the method
        **kwargs: Keyword arguments for the method

    Returns:
        A coroutine that calls the original method
    """
    async def _call_async():
        original_method = _ORIGINAL_METHODS.get(method_name)
        if original_method:
            result = original_method(async_bundle, *args, **kwargs)
        else:
            # Fallback (shouldn't happen if methods are registered)
            result = getattr(async_bundle, method_name)(*args, **kwargs)
        # If it's awaitable (coroutine), await it
        if hasattr(result, '__await__'):
            return await result
        return result

    return _call_async()


class SyncBundle:
    """Synchronous wrapper for PyBundle (read-only).

    Provides a synchronous interface to immutable Bundle operations.
    All async operations are automatically executed synchronously.
    """

    def __init__(self, async_bundle: Any) -> None:
        """Initialize synchronous bundle wrapper.

        Args:
            async_bundle: The underlying PyBundle instance
        """
        self._async = async_bundle

    # ======================== Properties ========================
    # These are already synchronous in the async bundle

    @property
    def schema(self) -> Any:
        """Get the schema of the bundle.

        Returns:
            PySchema object representing the current column structure
        """
        coro = _call_original_method(self._async, "schema")
        return _loop_manager.run_sync(coro)

    @property
    def name(self) -> Optional[str]:
        """Get the bundle name.

        Returns:
            Bundle name or None if not set
        """
        return self._async.name

    @property
    def description(self) -> Optional[str]:
        """Get the bundle description.

        Returns:
            Bundle description or None if not set
        """
        return self._async.description

    @property
    def version(self) -> str:
        """Get the bundle version.

        Returns:
            12-character hex version string
        """
        return self._async.version

    @property
    def url(self) -> str:
        """Get the bundle URL/path.

        Returns:
            Bundle storage location
        """
        return self._async.url

    # ======================== Synchronous Methods ========================

    def history(self) -> List[Any]:
        """Get the commit history of the bundle.

        Returns:
            List of commit objects with metadata
        """
        return self._async.history()

    # ======================== Async-to-Sync Conversions ========================

    def num_rows(self) -> int:
        """Get the number of rows in the bundle."""
        coro = _call_original_method(self._async, "num_rows")
        return _loop_manager.run_sync(coro)

    def explain(
        self,
        verbose: bool = False,
        analyze: bool = False,
        format: str = None,
        sql: str = None,
    ) -> ExplainResult:
        """Get the query execution plan.

        Args:
            verbose: If True, show more detailed plan information
            analyze: If True, run the plan and show actual execution statistics
            format: Output format - "indent" (default), "tree", or "graphviz"
            sql: Optional SQL statement to explain instead of the bundle's dataframe

        Returns:
            ExplainResult with readable string representation
        """
        coro = _call_original_method(
            self._async, "explain", verbose, analyze, format, sql
        )
        stream = _loop_manager.run_sync(coro)

        # Consume stream and collect plan rows
        async def _collect():
            batch = await stream.next_batch()
            rows = []
            if batch is not None:
                plan_types = batch.column("plan_type")
                plans = batch.column("plan")
                for i in range(batch.num_rows):
                    rows.append((str(plan_types[i]), str(plans[i])))
            return rows

        rows = _loop_manager.run_sync(_collect())
        return ExplainResult(rows)

    def to_pandas(self) -> Any:
        """Convert bundle data to pandas DataFrame."""
        coro = _call_original_method(self._async, "to_pandas")
        return _loop_manager.run_sync(coro)

    def to_polars(self) -> Any:
        """Convert bundle data to Polars DataFrame."""
        coro = _call_original_method(self._async, "to_polars")
        return _loop_manager.run_sync(coro)

    def to_numpy(self) -> Dict[str, Any]:
        """Convert bundle data to dict of numpy arrays."""
        coro = _call_original_method(self._async, "to_numpy")
        return _loop_manager.run_sync(coro)

    def to_dict(self) -> Dict[str, List[Any]]:
        """Convert bundle data to dict of lists."""
        coro = _call_original_method(self._async, "to_dict")
        return _loop_manager.run_sync(coro)

    def as_pyarrow(self) -> Any:
        """Get all data as PyArrow Table."""
        coro = _call_original_method(self._async, "as_pyarrow")
        return _loop_manager.run_sync(coro)

    def view(self, identifier: str) -> "SyncBundle":
        """Open a named view as its own read-only ``SyncBundle``.

        Views in bundlebase aren't queryable as tables (you don't ``SELECT
        FROM message_events``); ``view()`` returns a sub-bundle scoped to
        the view's SQL, and the same ``query("... FROM bundle ...")``
        idioms apply against the returned bundle.
        """
        coro = _call_original_method(self._async, "view", identifier)
        async_bundle = _loop_manager.run_sync(coro)
        return SyncBundle(async_bundle)

    def views(self) -> Dict[str, str]:
        """Return ``{view_id: view_name}`` for every view on this bundle."""
        return self._async.views()

    def arrow_reader(self) -> "pa.RecordBatchReader":
        """Create a fresh Arrow reader; recreate it for another scan."""
        async def _prepare_reader():
            return await self._async.arrow_reader()

        return _loop_manager.run_sync(_prepare_reader())

    def stream_batches(
        self, sql: Optional[str] = None
    ) -> Iterator["pa.RecordBatch"]:
        """Yield ``pyarrow.RecordBatch`` objects synchronously, one at a time.

        With no SQL, streams the bundle's full dataframe (same shape as
        ``to_pandas()``). With ``sql``, runs the query and streams its
        result batches — equivalent to ``query(sql).stream_batches()`` but
        without the intermediate ``SyncQueryResult`` round-trip.

        Drives the async iterator one ``__anext__`` per yield so memory
        stays bounded by a single batch.
        """
        # Both paths funnel through QueryResult.stream_batches: with no SQL
        # we just SELECT the full bundle, which mirrors `to_pandas()`.
        effective_sql = sql if sql is not None else "SELECT * FROM bundle"

        async def _open_iter():
            async_result = await self._async.query(effective_sql, [], None)
            return async_result.stream_batches().__aiter__()

        async_iter = _loop_manager.run_sync(_open_iter())

        async def _next_batch():
            try:
                return (False, await async_iter.__anext__())
            except StopAsyncIteration:
                return (True, None)

        while True:
            done, batch = _loop_manager.run_sync(_next_batch())
            if done:
                return
            yield batch

    def extend(
        self,
        data_dir: Optional[str] = None,
    ) -> "SyncBundleBuilder":
        """Extend this bundle to create a new BundleBuilder.

        This is the primary way to create a new BundleBuilder from an existing bundle.
        The new builder can optionally have a different data directory.

        Args:
            data_dir: Optional new data directory. If None, uses the current bundle's data_dir.

        Returns:
            New SyncBundleBuilder

        Example:
            # Extend with just a new data directory
            builder = bundle.extend(data_dir="s3://bucket/new")

            # Extend and then filter
            builder = bundle.extend()
            builder.filter("active = true", [])

        Raises:
            ValueError: If data_dir is invalid
        """
        # extend() is async in Rust, so we need to await it
        coro = _call_original_method(self._async, "extend", data_dir)
        async_extended = _loop_manager.run_sync(coro)
        return SyncBundleBuilder(async_extended)

    def query(self, sql: str, params: Optional[List[Any]] = None, hard_limit: Optional[int] = None) -> SyncQueryResult:
        """Execute a SQL query and return streaming results.

        Unlike extend() with SQL, this does NOT create a new BundleBuilder.
        It directly executes the query and returns the results.

        Args:
            sql: SQL query string
            params: Optional list of parameters for parameterized queries.
                    If None, defaults to empty list.
            hard_limit: Optional maximum number of rows to return. Applied at
                        the DataFrame level for efficient execution. If None,
                        no limit is applied.

        Returns:
            SyncQueryResult that can be converted to pandas/polars.
        """
        # Call the wrapped query method which returns QueryResult
        async def _query_async():
            # self._async.query is the wrapped method that returns QueryResult
            return await self._async.query(sql, params, hard_limit)

        async_result = _loop_manager.run_sync(_query_async())
        return SyncQueryResult(async_result)


    def semantic_model(self) -> Dict[str, Any]:
        """Project current native metadata as a validated Apache Ossie document."""
        return _loop_manager.run_sync(_call_original_method(self._async, "semantic_model"))

    def export_semantic_model(self, path: str) -> None:
        """Export the semantic projection to a JSON or YAML file."""
        return _loop_manager.run_sync(_call_original_method(self._async, "export_semantic_model", path))

    def execute(self, sql: str, params: Optional[List[Any]] = None) -> SyncQueryResult:
        """Execute SQL or a Bundlebase command using the normal dispatcher."""
        return SyncQueryResult(_loop_manager.run_sync(_call_original_method(self._async, "execute", sql, params)))

    def metrics(self) -> List[Dict[str, Optional[str]]]:
        """Named metrics defined on the bundle, in name order.

        Returns:
            List of ``{"name", "expression", "description"}`` dicts. Expressions
            use the columns' current names.
        """
        return self._async.metrics()

    def column_descriptions(self) -> Dict[str, str]:
        """Column descriptions as ``{column_name: description}``."""
        return self._async.column_descriptions()

    def compute_metric(
        self,
        name: str,
        dimensions: Optional[List[str]] = None,
        limit: Optional[int] = None,
    ) -> SyncQueryResult:
        """Evaluate a named metric, optionally grouped by dimension columns.

        Args:
            name: Metric name
            dimensions: Optional columns to group by
            limit: Optional maximum number of rows

        Returns:
            SyncQueryResult with one column per dimension plus the metric.

        Example:
            >>> bundle.compute_metric("revenue", ["region"]).to_pandas()
        """
        async def _compute():
            return await self._async.compute_metric(name, dimensions, limit)

        return SyncQueryResult(_loop_manager.run_sync(_compute()))

    def data_quality(self) -> Dict[str, Any]:
        """Profile every column: null/distinct counts and suggested casts.

        Returns:
            ``{"total_rows": int, "columns": [{"name", "non_null", "null_count",
            "null_rate", "distinct", "all_null", "constant", "suggested_cast"}]}``
        """
        async def _profile():
            return await self._async.data_quality()

        return _loop_manager.run_sync(_profile())

    def describe_function(self, name: str) -> "SyncQueryResult":
        """Describe a registered function's metadata.

        Returns a table with columns: name, kind, input_types, return_type,
        runner, logic, platform, temporary.

        Args:
            name: Dotted function name (e.g., "acme.double_val")

        Returns:
            SyncQueryResult with function metadata
        """
        coro = _call_original_method(self._async, "describe_function", name)
        async_result = _loop_manager.run_sync(coro)
        return SyncQueryResult(async_result)

    def generate_report(self, id: str, output: str, no_branding: bool = False) -> str:
        """Generate a PDF from a stored report template.

        Args:
            id: Report identifier
            output: Output PDF path
            no_branding: Disable 'Created by Bundlebase' footer

        Returns:
            Success message
        """
        coro = _call_original_method(self._async, "generate_report", id, output, no_branding)
        return _loop_manager.run_sync(coro)

    def describe_data(self, columns: List[Union[str, Tuple[str, str]]]) -> "SyncQueryResult":
        """Describe data quality and statistics for specified columns.

        Returns per-column stats: min, max, avg, null counts, top 10 values,
        and top 10 invalid values (when expected types are specified).

        Args:
            columns: List of column names (str) or tuples of (column_name, expected_type).
                     Example: ["age", "salary"] or [("price", "Float64"), "name"]

        Returns:
            SyncQueryResult with column statistics
        """
        coro = _call_original_method(self._async, "describe_data", columns)
        async_result = _loop_manager.run_sync(coro)
        return SyncQueryResult(async_result)

    def test_connector(self, name: str, **kwargs: str) -> "SyncQueryResult":
        """Test an already-imported connector by name.

        Calls discover() then data() to validate the integration without
        modifying the bundle.

        Args:
            name: Connector name (e.g., "http", "acme.weather")
            **kwargs: Connector arguments (e.g., url="https://example.com/data.csv")

        Returns:
            SyncQueryResult with sections: discover, schema, sample, result
        """
        coro = _call_original_method(self._async, "test_connector", name, **kwargs)
        async_result = _loop_manager.run_sync(coro)
        return SyncQueryResult(async_result)

    def test_temp_connector(self, from_: str, **kwargs: str) -> "SyncQueryResult":
        """Test a connector inline without importing it first.

        Calls discover() then data() to validate the integration without
        modifying the bundle.

        Args:
            from_: Runtime and entrypoint string (e.g., "python::my_module:MyConnector")
            **kwargs: Connector arguments

        Returns:
            SyncQueryResult with sections: discover, schema, sample, result
        """
        coro = _call_original_method(self._async, "test_temp_connector", from_, **kwargs)
        async_result = _loop_manager.run_sync(coro)
        return SyncQueryResult(async_result)

    def import_temp_connector(
        self, name: str, from_: str,
        platform: str = "*/*"
    ) -> "SyncBundle":
        """Load a temporary connector with runtime-only logic (not persisted).

        Temporary connectors are session-scoped and support all runners
        including ``python``.  They are not saved on commit and must be
        re-registered each session.

        Args:
            name: Dot-separated connector name (e.g., "acme.weather")
            from_: Runtime and logic string (e.g., "python::mod:Class")
            platform: Docker-style platform string (default: "*/*")

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(
            self._async, "import_temp_connector", name, from_, platform
        )
        _loop_manager.run_sync(coro)
        return self

    def drop_temp_connector(
        self, name: str, platform: str = None
    ) -> str:
        """Drop temporary (runtime-only) connector for a connector definition.

        Args:
            name: The defined connector name
            platform: Optional platform filter (e.g., "linux/amd64"). None drops all.

        Returns:
            Message describing what was dropped
        """
        coro = _call_original_method(
            self._async, "drop_temp_connector", name, platform
        )
        return _loop_manager.run_sync(coro)

    def import_temp_function(
        self, name: str, from_: str, platform: str = "*/*"
    ) -> "SyncBundle":
        """Load a temporary SQL function (not persisted).

        Types and kind are auto-detected from the function's manifest
        (``bundlebase_metadata()``).

        Args:
            name: Dotted function name (e.g., "acme.double_val")
            from_: Runtime and logic string (e.g., "python::mod:func")
            platform: Platform in os/arch format (default "*/*")

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(
            self._async, "import_temp_function", name, from_, platform
        )
        _loop_manager.run_sync(coro)
        return self

    def drop_temp_function(
        self, name: str, platform: str = None
    ) -> str:
        """Drop a temporary function.

        Args:
            name: The dotted function name (e.g., "acme.double_val")
            platform: Optional platform filter. None drops all.

        Returns:
            Message describing what was dropped
        """
        coro = _call_original_method(
            self._async, "drop_temp_function", name, platform
        )
        return _loop_manager.run_sync(coro)

    def verify_data(self) -> Any:
        """Verify the integrity of all files in the bundle (SHA256 hashes).

        Returns:
            VerificationResults describing each file's status
        """
        coro = _call_original_method(self._async, "verify_data")
        return _loop_manager.run_sync(coro)


class SyncBundleBuilder(SyncBundle):
    """Synchronous wrapper for PyBundleBuilder (mutable).

    Provides a synchronous interface to mutable Bundle operations
    with fluent chaining support (no await needed).

    Persistent vs Temporary imports:
        Functions and connectors can be imported as **persistent** or
        **temporary (temp)**:

        - **Temporary** (``import_temp_function`` / ``import_temp_connector``):
          Session-scoped, supports all runners including ``python``.  Not
          saved on commit; must be re-registered each session.  Corresponds
          to ``IMPORT TEMP FUNCTION`` / ``IMPORT TEMP CONNECTOR`` in SQL.

        - **Persistent** (``import_function`` / ``import_connector``):
          Bundled into the data package and replayed on open.  Requires a
          serializable runner (not ``python``).  Corresponds to
          ``IMPORT FUNCTION`` / ``IMPORT CONNECTOR`` in SQL.

        Temp definitions override persistent ones at resolution time.

    Example:
        >>> c = bb.create()
        >>> c.attach("data.parquet").filter("SELECT * FROM bundle WHERE active = true").drop_column("email")
        >>> df = c.to_pandas()
    """

    # ======================== Mutable Operations ========================
    # All mutation methods return self to enable fluent chaining

    def attach(self, location: str, pack: str = "base") -> "SyncBundleBuilder":
        """Attach a data source to the bundle.

        Args:
            location: The URL/path of the data to attach
            pack: The pack to attach to. Use "base" for the base pack,
                  or a join name to attach to that join's pack.

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "attach", location, pack)
        self._async = _loop_manager.run_sync(coro)
        return self

    def detach_block(self, location: str) -> "SyncBundleBuilder":
        """Detach a data block from the bundle by its location.

        Args:
            location: The location (URL) of the block to detach

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "detach_block", location)
        self._async = _loop_manager.run_sync(coro)
        return self

    def replace_block(self, old_location: str, new_location: str) -> "SyncBundleBuilder":
        """Replace a block's data location in the bundle.

        Changes where a block's data is read from without changing the block's
        identity. Useful when data files are moved to a new location.

        Args:
            old_location: The current location (URL) of the block
            new_location: The new location (URL) to read data from

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "replace_block", old_location, new_location)
        self._async = _loop_manager.run_sync(coro)
        return self

    def add_column(self, name: str, expression: str) -> "SyncBundleBuilder":
        """Add a computed column to the bundle.

        Args:
            name: Name for the new column
            expression: SQL expression to compute the column value
        """
        coro = _call_original_method(self._async, "add_column", name, expression)
        self._async = _loop_manager.run_sync(coro)
        return self

    def drop_column(self, name: str) -> "SyncBundleBuilder":
        """Remove a column from the bundle."""
        coro = _call_original_method(self._async, "drop_column", name)
        self._async = _loop_manager.run_sync(coro)
        return self

    def describe_column(self, name: str, description: str) -> "SyncBundleBuilder":
        """Attach a semantic description to a column.

        Args:
            name: Column to describe
            description: What the column means (surfaced to agents and BI tools)
        """
        coro = _call_original_method(self._async, "describe_column", name, description)
        self._async = _loop_manager.run_sync(coro)
        return self

    def apply_semantic_model(self, document: Dict[str, Any], replace: bool = False) -> "SyncBundleBuilder":
        """Apply a document as ordinary native edits; replace also clears omitted metadata."""
        self._async = _loop_manager.run_sync(_call_original_method(self._async, "apply_semantic_model", document, replace))
        return self

    def import_semantic_model(self, path: str, replace: bool = False) -> "SyncBundleBuilder":
        """Import an Ossie JSON/YAML file as native metadata edits."""
        self._async = _loop_manager.run_sync(_call_original_method(self._async, "import_semantic_model", path, replace))
        return self

    def preview_semantic_model(self, document: Dict[str, Any], replace: bool = False) -> List[Any]:
        """Preview ordinary operations without mutating the bundle."""
        return _loop_manager.run_sync(_call_original_method(self._async, "preview_semantic_model", document, replace))

    def set_column_label(self, name: str, label: Optional[str] = None) -> "SyncBundleBuilder":
        """Set a column label, or clear it with None."""
        self._async = _loop_manager.run_sync(_call_original_method(self._async, "set_column_label", name, label))
        return self

    def set_metric_expression(self, name: str, expression: str) -> "SyncBundleBuilder":
        """Change only a metric's expression."""
        self._async = _loop_manager.run_sync(_call_original_method(self._async, "set_metric_expression", name, expression))
        return self

    def set_metric_description(self, name: str, description: Optional[str] = None) -> "SyncBundleBuilder":
        """Set a metric description, or clear it with None."""
        self._async = _loop_manager.run_sync(_call_original_method(self._async, "set_metric_description", name, description))
        return self

    def set_ai_context(self, target: str, context: Any = None, *, name: Optional[str] = None, member: Optional[str] = None) -> "SyncBundleBuilder":
        """Set/clear AI context on model, dataset, column, or metric."""
        self._async = _loop_manager.run_sync(_call_original_method(self._async, "set_ai_context", target, context, name=name, member=member))
        return self

    def define_metric(self, name: str, expression: str, description: Optional[str] = None) -> "SyncBundleBuilder":
        """Define (or redefine) a named metric — a reusable aggregate expression.

        Args:
            name: Metric name (e.g. "total_revenue")
            expression: Aggregate SQL expression (e.g. "SUM(amount)")
            description: Optional human/agent-readable description
        """
        coro = _call_original_method(self._async, "define_metric", name, expression, description)
        self._async = _loop_manager.run_sync(coro)
        return self

    def drop_metric(self, name: str) -> "SyncBundleBuilder":
        """Remove a named metric (a no-op if it was never defined).

        Args:
            name: Metric name
        """
        coro = _call_original_method(self._async, "drop_metric", name)
        self._async = _loop_manager.run_sync(coro)
        return self

    def create_report(self, id: str, name: str, description: str, content: str) -> "SyncBundleBuilder":
        """Create or replace a stored report template.

        Args:
            id: Unique identifier for the report (alphanumeric, _, -)
            name: Human-readable name
            description: Description of the report
            content: Markdown content with bundlebase fenced blocks
        """
        coro = _call_original_method(self._async, "create_report", id, name, description, content)
        self._async = _loop_manager.run_sync(coro)
        return self

    def drop_report(self, id: str) -> "SyncBundleBuilder":
        """Remove a stored report by id."""
        coro = _call_original_method(self._async, "drop_report", id)
        self._async = _loop_manager.run_sync(coro)
        return self

    def generate_report(self, id: str, output: str, no_branding: bool = False) -> str:
        """Generate a PDF from a stored report template.

        Args:
            id: Report identifier
            output: Output PDF path
            no_branding: Disable 'Created by Bundlebase' footer

        Returns:
            Success message
        """
        coro = _call_original_method(self._async, "generate_report", id, output, no_branding)
        return _loop_manager.run_sync(coro)

    def cast_column(self, name: str, new_type: str) -> "SyncBundleBuilder":
        """Cast a column to a different data type.

        Args:
            name: Name of the column to cast
            new_type: Target type (e.g., "integer", "float", "string")
        """
        coro = _call_original_method(self._async, "cast_column", name, new_type)
        self._async = _loop_manager.run_sync(coro)
        return self

    def normalize_column_names(self) -> "SyncBundleBuilder":
        """Normalize all column names to lowercase+underscore identifiers."""
        coro = _call_original_method(self._async, "normalize_column_names")
        self._async = _loop_manager.run_sync(coro)
        return self

    def rename_column(self, old_name: str, new_name: str) -> "SyncBundleBuilder":
        """Rename a column.

        Args:
            old_name: Current column name
            new_name: New column name

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "rename_column", old_name, new_name)
        self._async = _loop_manager.run_sync(coro)
        return self

    def filter(self, query: str, params: Optional[List[Any]] = None) -> "SyncBundleBuilder":
        """Filter rows based on a SQL SELECT query.

        Args:
            query: SQL SELECT query (e.g., "SELECT * FROM bundle WHERE salary > $1")
            params: Optional list of parameters for parameterized queries ($1, $2, etc.).
                    If None, defaults to empty list.

        Returns:
            Self for fluent chaining

        Example:
            >>> c.filter("SELECT * FROM bundle WHERE salary > $1", [50000.0])
            >>> c.filter("SELECT * FROM bundle WHERE active = true")
        """
        if params is None:
            params = []
        coro = _call_original_method(self._async, "filter", query, params)
        self._async = _loop_manager.run_sync(coro)
        return self

    def delete(self, where_clause: str) -> "SyncBundleBuilder":
        """Delete rows matching a WHERE condition.

        Args:
            where_clause: SQL WHERE condition (e.g., "salary < 0")

        Returns:
            Self for fluent chaining

        Example:
            >>> c.delete("salary < 0")
            >>> c.delete("status = 'inactive' AND last_login < '2020-01-01'")
        """
        coro = _call_original_method(self._async, "delete", where_clause)
        self._async = _loop_manager.run_sync(coro)
        return self

    def update(self, set_where: str) -> "SyncBundleBuilder":
        """Update rows matching a WHERE condition with new values.

        Args:
            set_where: SET and WHERE clause (e.g., "SET salary = 100 WHERE id = 1")

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "update", set_where)
        self._async = _loop_manager.run_sync(coro)
        return self

    def always_delete(self, where_clause: str) -> "SyncBundleBuilder":
        """Register a persistent always-delete rule and immediately delete matching rows.

        Args:
            where_clause: SQL WHERE condition (e.g., "salary < 0")

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "always_delete", where_clause)
        self._async = _loop_manager.run_sync(coro)
        return self

    def drop_always_delete(self, where_clause: Optional[str] = None) -> "SyncBundleBuilder":
        """Remove always-delete rules.

        Args:
            where_clause: Specific rule to remove, or None to remove all rules

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "drop_always_delete", where_clause)
        self._async = _loop_manager.run_sync(coro)
        return self

    def always_update(self, set_where: str) -> "SyncBundleBuilder":
        """Register a persistent always-update rule and immediately update matching rows.

        Args:
            set_where: SET and WHERE clause (e.g., "SET salary = 0 WHERE salary < 0")

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "always_update", set_where)
        self._async = _loop_manager.run_sync(coro)
        return self

    def drop_always_update(self, rule_text: Optional[str] = None) -> "SyncBundleBuilder":
        """Remove always-update rules.

        Args:
            rule_text: Specific rule to remove ("SET ... WHERE ..."), or None to remove all

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "drop_always_update", rule_text)
        self._async = _loop_manager.run_sync(coro)
        return self

    def join(
        self,
        name: str,
        expression: str,
        location: Optional[str] = None,
        join_type: str = "inner",
    ) -> "SyncBundleBuilder":
        """Join with another data source.

        If location is None, the join point is created without any initial data.
        Data can be attached later using attach(location, pack=name) or create_source(pack=name).

        Args:
            name: Name for the joined pack
            expression: SQL join expression (e.g., "customer_id = sale_customer")
            location: Optional URL/path of the data to join
            join_type: Join type - "inner", "left", "right", or "full" (default: "inner")
        """
        coro = _call_original_method(self._async, "join", name, expression, location, join_type)
        self._async = _loop_manager.run_sync(coro)
        return self

    def drop_join(self, join_name: str) -> "SyncBundleBuilder":
        """Drop an existing join.

        Args:
            join_name: Name of the join to drop

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "drop_join", join_name)
        self._async = _loop_manager.run_sync(coro)
        return self

    def create_source(
        self,
        connector: str,
        args: Optional[Dict[str, str]] = None,
        pack: str = "base",
        save_as: str = None,
        min_batch: str = None,
        *,
        fetch: bool = True,
    ) -> "SyncBundleBuilder":
        """Create a data source for a pack.

        Args:
            connector: Connector name (e.g., "remote_dir" for built-in, "acme.weather" for custom)
            args: Optional dictionary of connector-specific arguments
            pack: Which pack to define the source for:
                - "base" (default): The base pack
                - A join name: A joined pack by its join name
            save_as: How to store fetched data:
                - None (default): Auto (converts to parquet)
                - "copy": Keep original format as-is
                - "parquet": Convert to parquet
                - "ref": Reference remote URL without downloading
            min_batch: Optional minimum batch threshold for merging small files.
                Use a human-readable size such as "15M", "500K", or "3G".
                When set, small files are merged
                into larger blocks until the threshold is reached, reducing
                per-file overhead.
            fetch: Run the implicit FETCH that normally follows source
                definition. Set to ``False`` to ship an "empty" bundle whose
                recipients fetch their own data (default: True).

        Returns:
            Self for fluent chaining
        """
        merged_args = dict(args or {})
        if save_as is not None:
            merged_args["save_as"] = save_as
        if min_batch is not None:
            merged_args["min_batch"] = str(min_batch)
        coro = _call_original_method(
            self._async, "create_source", connector, merged_args, pack, fetch=fetch
        )
        self._async = _loop_manager.run_sync(coro)
        return self

    def import_connector(
        self,
        name: str,
        from_: str,
        platform: str = "*/*",
        *,
        src: str | None = None,
    ) -> "SyncBundleBuilder":
        """Load a named connector with logic (persisted).

        Persistent connectors are bundled into the data package and replayed
        on open.  The ``python`` runner cannot be persisted -- use
        ``import_temp_connector`` for in-process Python connectors.

        Args:
            name: Dot-separated connector name (e.g., "acme.weather")
            from_: Runtime and logic string (e.g., "python::mod:Class")
            platform: Docker-style platform string (default: "*/*")
            src: Optional path to a source archive (zip) bundled alongside
                the connector. Recoverable later via ``EXPORT SOURCE``.

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(
            self._async, "import_connector", name, from_, platform, src=src
        )
        self._async = _loop_manager.run_sync(coro)
        return self

    def describe_function(self, name: str) -> "SyncQueryResult":
        """Describe a registered function's metadata.

        Returns a table with columns: name, kind, input_types, return_type,
        runner, logic, platform, temporary.

        Args:
            name: Dotted function name (e.g., "acme.double_val")

        Returns:
            SyncQueryResult with function metadata
        """
        coro = _call_original_method(self._async, "describe_function", name)
        async_result = _loop_manager.run_sync(coro)
        return SyncQueryResult(async_result)

    def describe_data(self, columns: List[Union[str, Tuple[str, str]]]) -> "SyncQueryResult":
        """Describe data quality and statistics for specified columns.

        Returns per-column stats: min, max, avg, null counts, top 10 values,
        and top 10 invalid values (when expected types are specified).

        Args:
            columns: List of column names (str) or tuples of (column_name, expected_type).
                     Example: ["age", "salary"] or [("price", "Float64"), "name"]

        Returns:
            SyncQueryResult with column statistics
        """
        coro = _call_original_method(self._async, "describe_data", columns)
        async_result = _loop_manager.run_sync(coro)
        return SyncQueryResult(async_result)

    def test_connector(self, name: str, **kwargs: str) -> "SyncQueryResult":
        """Test an already-imported connector by name.

        Calls discover() then data() to validate the integration without
        modifying the bundle.

        Args:
            name: Connector name (e.g., "http", "acme.weather")
            **kwargs: Connector arguments (e.g., url="https://example.com/data.csv")

        Returns:
            SyncQueryResult with sections: discover, schema, sample, result
        """
        coro = _call_original_method(self._async, "test_connector", name, **kwargs)
        async_result = _loop_manager.run_sync(coro)
        return SyncQueryResult(async_result)

    def test_temp_connector(self, from_: str, **kwargs: str) -> "SyncQueryResult":
        """Test a connector inline without importing it first.

        Calls discover() then data() to validate the integration without
        modifying the bundle.

        Args:
            from_: Runtime and entrypoint string (e.g., "python::my_module:MyConnector")
            **kwargs: Connector arguments

        Returns:
            SyncQueryResult with sections: discover, schema, sample, result
        """
        coro = _call_original_method(self._async, "test_temp_connector", from_, **kwargs)
        async_result = _loop_manager.run_sync(coro)
        return SyncQueryResult(async_result)

    def import_temp_connector(
        self, name: str, from_: str,
        platform: str = "*/*"
    ) -> "SyncBundleBuilder":
        """Load a temporary connector with runtime-only logic (not persisted).

        Temporary connectors are session-scoped and support all runners
        including ``python``.  They are not saved on commit and must be
        re-registered each session.

        Args:
            name: Dot-separated connector name (e.g., "acme.weather")
            from_: Runtime and logic string (e.g., "python::mod:Class")
            platform: Docker-style platform string (default: "*/*")

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(
            self._async, "import_temp_connector", name, from_, platform
        )
        self._async = _loop_manager.run_sync(coro)
        return self

    def rename_connector(
        self, old_name: str, new_name: str
    ) -> "SyncBundleBuilder":
        """Rename a connector to a new dotted name.

        Renames all entries and updates sources referencing the old connector name.

        Args:
            old_name: Current connector name (e.g., "acme.weather")
            new_name: New connector name (e.g., "acme.weather_v2")

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(
            self._async, "rename_connector", old_name, new_name
        )
        self._async = _loop_manager.run_sync(coro)
        return self

    def drop_connector(
        self, name: str, platform: str = None
    ) -> "SyncBundleBuilder":
        """Drop a connector. Without a platform, removes the entire definition.
        With a platform, removes only the logic for that platform.

        Args:
            name: The dotted connector name (e.g., "acme.weather")
            platform: Optional platform filter (e.g., "linux/amd64"). None drops entire connector.

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(
            self._async, "drop_connector", name, platform
        )
        self._async = _loop_manager.run_sync(coro)
        return self

    def drop_temp_connector(
        self, name: str, platform: str = None
    ) -> str:
        """Drop temporary (runtime-only) connector for a connector definition.

        Args:
            name: The defined connector name
            platform: Optional platform filter (e.g., "linux/amd64"). None drops all.

        Returns:
            Message describing what was dropped
        """
        coro = _call_original_method(
            self._async, "drop_temp_connector", name, platform
        )
        return _loop_manager.run_sync(coro)

    def drop_temp_function(
        self, name: str, platform: str = None
    ) -> str:
        """Drop a temporary function.

        Args:
            name: The dotted function name (e.g., "acme.double_val")
            platform: Optional platform filter. None drops all.

        Returns:
            Message describing what was dropped
        """
        coro = _call_original_method(
            self._async, "drop_temp_function", name, platform
        )
        return _loop_manager.run_sync(coro)

    def fetch(self, pack: str = "base", mode: str = "add") -> List["FetchResults"]:
        """Fetch data from sources for a pack.

        Checks the pack's sources for new files and attaches them to the bundle.

        Args:
            pack: Which pack to fetch sources for:
                - "base" (default): The base pack
                - A join name: A joined pack by its join name
            mode: Sync mode (default: "add"):
                - "add": Only attach new files
                - "update": Add new files and replace changed files
                - "sync": Add new, replace changed, and remove deleted files

        Returns:
            List of FetchResults, one for each source in the pack.
            Each result lists the source locations that were added, modified,
            or removed (one entry per ``DiscoveredLocation`` — not per bundle
            block, since ``MIN BATCH`` may merge several into one).
        """
        coro = _call_original_method(self._async, "fetch", pack, mode)
        return _loop_manager.run_sync(coro)

    def fetch_all(self, mode: str = "add") -> List["FetchResults"]:
        """Fetch data from all defined sources.

        Checks all defined sources for new files and attaches them to the bundle.

        Args:
            mode: Sync mode (default: "add"):
                - "add": Only attach new files
                - "update": Add new files and replace changed files
                - "sync": Add new, replace changed, and remove deleted files

        Returns:
            List of FetchResults, one for each source across all packs.
            Includes results for sources with no changes (empty results).
        """
        coro = _call_original_method(self._async, "fetch_all", mode)
        return _loop_manager.run_sync(coro)

    def extend(
        self,
        data_dir: Optional[str] = None,
    ) -> "SyncBundleBuilder":
        """Extend this bundle to create a new BundleBuilder.

        Args:
            data_dir: Optional new data directory. If None, uses the current bundle's data_dir.

        Returns:
            New SyncBundleBuilder

        Example:
            # Extend and then filter
            extended = c.extend()
            extended.filter("active = true", [])
        """
        # extend() is async in Rust. Call the builder's own extend directly:
        # the registered _ORIGINAL_METHODS["extend"] is PyBundle.extend, whose
        # descriptor does not apply to a PyBundleBuilder (bb-cko).
        async def _extend_async():
            return await self._async.extend(data_dir)

        async_extended = _loop_manager.run_sync(_extend_async())
        return SyncBundleBuilder(async_extended)

    def status(self) -> Any:
        """Get the uncommitted changes staged on this builder.

        Returns:
            PyBundleStatus with ``change_count``, ``total_operations``, and
            ``changes`` (read-only opened bundles have no uncommitted status, so
            this method lives on the builder only).
        """
        return self._async.status()

    def query(self, sql: str, params: Optional[List[Any]] = None, hard_limit: Optional[int] = None) -> SyncQueryResult:
        """Execute a SQL query and return streaming results.

        Unlike extend() with SQL, this does NOT create a new BundleBuilder.
        It directly executes the query and returns the results.

        Args:
            sql: SQL query string
            params: Optional list of parameters for parameterized queries.
                    If None, defaults to empty list.
            hard_limit: Optional maximum number of rows to return. Applied at
                        the DataFrame level for efficient execution. If None,
                        no limit is applied.

        Returns:
            SyncQueryResult that can be converted to pandas/polars.
        """
        # Call the wrapped query method which returns QueryResult
        async def _query_async():
            return await self._async.query(sql, params, hard_limit)

        async_result = _loop_manager.run_sync(_query_async())
        return SyncQueryResult(async_result)

    def create_view(self, name: str, sql: str) -> "SyncBundleBuilder":
        """Create a view from a SQL query.

        Args:
            name: Name for the new view
            sql: SQL query defining the view contents

        Returns:
            SyncBundleBuilder for the new view
        """
        coro = _call_original_method(self._async, "create_view", name, sql)
        view_async = _loop_manager.run_sync(coro)
        return SyncBundleBuilder(view_async)

    def set_name(self, name: str) -> "SyncBundleBuilder":
        """Set the bundle name."""
        coro = _call_original_method(self._async, "set_name", name)
        self._async = _loop_manager.run_sync(coro)
        return self

    def set_description(self, desc: str) -> "SyncBundleBuilder":
        """Set the bundle description."""
        coro = _call_original_method(self._async, "set_description", desc)
        self._async = _loop_manager.run_sync(coro)
        return self

    def import_function(
        self, name: str, from_: str, platform: str = "*/*",
    ) -> "SyncBundleBuilder":
        """Load a named SQL function (persisted).

        Persistent functions are bundled into the data package and replayed on
        open.  The ``python`` runner cannot be persisted -- use
        ``import_temp_function`` for in-process Python functions.

        Types and kind are auto-detected from the function's manifest.

        Args:
            name: Dotted function name (e.g., "acme.double_val") or wildcard (e.g., "acme.*")
            from_: Runtime and logic string (e.g., "python::mod:func")
            platform: Platform in os/arch format (default "*/*")

        Returns:
            SyncBundleBuilder for chaining
        """
        coro = _call_original_method(self._async, "import_function", name, from_, platform)
        self._async = _loop_manager.run_sync(coro)
        return self

    def import_temp_function(
        self, name: str, from_: str, platform: str = "*/*"
    ) -> "SyncBundleBuilder":
        """Load a temporary SQL function (not persisted).

        Types and kind are auto-detected from the function's manifest
        (``bundlebase_metadata()``).

        Args:
            name: Dotted function name (e.g., "acme.double_val")
            from_: Runtime and logic string (e.g., "python::mod:func")
            platform: Platform in os/arch format (default "*/*")

        Returns:
            SyncBundleBuilder for chaining
        """
        coro = _call_original_method(self._async, "import_temp_function", name, from_, platform)
        self._async = _loop_manager.run_sync(coro)
        return self

    def rename_function(
        self, old_name: str, new_name: str
    ) -> "SyncBundleBuilder":
        """Rename a function to a new dotted name.

        Renames all entries, deregisters old UDFs, and re-registers under the new name.

        Args:
            old_name: Current function name (e.g., "acme.double_val")
            new_name: New function name (e.g., "acme.double_val_v2")

        Returns:
            SyncBundleBuilder for chaining
        """
        coro = _call_original_method(
            self._async, "rename_function", old_name, new_name
        )
        self._async = _loop_manager.run_sync(coro)
        return self

    def verify_data(self, update_versions: bool = False) -> Any:
        """Verify the integrity of all files in the bundle (SHA256 hashes).

        Args:
            update_versions: When True, refresh stored version metadata for
                files whose hashes match.

        Returns:
            VerificationResults describing each file's status
        """
        coro = _call_original_method(self._async, "verify_data", update_versions)
        return _loop_manager.run_sync(coro)

    def drop_function(
        self, name: str, platform: str = None
    ) -> "SyncBundleBuilder":
        """Drop a function. Without a platform, removes the entire definition.
        With a platform, removes only the logic for that platform.

        Args:
            name: The dotted function name (e.g., "acme.double_val")
            platform: Optional platform filter (e.g., "linux/amd64"). None drops entire function.

        Returns:
            SyncBundleBuilder for chaining
        """
        coro = _call_original_method(self._async, "drop_function", name, platform)
        self._async = _loop_manager.run_sync(coro)
        return self

    def create_index(
        self,
        columns: Union[str, List[str]],
        index_type: str,
        args: Optional[Dict[str, str]] = None,
        name: Optional[str] = None
    ) -> "SyncBundleBuilder":
        """Create an index on one or more columns.

        Args:
            columns: Column name (str) or list of column names (list[str])
            index_type: Index type - "btree" or "text"
            args: Optional index-specific arguments (e.g., {"tokenizer": "en_stem"})
            name: Optional index name (for text indexes). Auto-generated if not provided.
        """
        coro = _call_original_method(self._async, "create_index", columns, index_type, args, name)
        self._async = _loop_manager.run_sync(coro)
        return self

    def drop_index(self, column: str) -> "SyncBundleBuilder":
        """Drop an index from a column."""
        coro = _call_original_method(self._async, "drop_index", column)
        self._async = _loop_manager.run_sync(coro)
        return self

    def rebuild_index(self, column: str) -> "SyncBundleBuilder":
        """Rebuild an existing index on a column."""
        coro = _call_original_method(self._async, "rebuild_index", column)
        self._async = _loop_manager.run_sync(coro)
        return self

    def reindex(self) -> "SyncBundleBuilder":
        """Create indexes for columns that don't have them yet.

        Iterates through all defined indexes and creates index files for any blocks
        that don't have indexes yet. This is useful after attaching new data or
        recovering from partial index creation failures.

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "reindex")
        self._async = _loop_manager.run_sync(coro)
        return self

    def checkpoint(self) -> "SyncBundleBuilder":
        """Cache the committed manifests in a replay checkpoint.

        Does not commit pending changes or add an operation to history.

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "checkpoint")
        self._async = _loop_manager.run_sync(coro)
        return self

    def checkpoint_prune(self) -> "SyncBundleBuilder":
        """Delete all checkpoint files except the one in use.

        Manifests and data files are never deleted.

        Returns:
            Self for fluent chaining
        """
        coro = _call_original_method(self._async, "checkpoint_prune")
        self._async = _loop_manager.run_sync(coro)
        return self

    def commit(self, message: str) -> Any:
        """Commit changes to persistent storage."""
        coro = _call_original_method(self._async, "commit", message)
        return _loop_manager.run_sync(coro)

    def export_tar(self, tar_path: str, *, gzip: bool = False) -> "SyncBundleBuilder":
        """Export this bundle as a single ``.tar`` archive at ``tar_path``.

        The directory bundle on disk is not modified; this writes a portable,
        single-file copy. Note that **FFI connector binaries cannot be
        ``dlopen``-ed from inside a tar** — recipients of a tar bundle that
        contains FFI connectors must extract it (e.g. ``tar -xf bundle.tar``)
        before fetching.

        Args:
            tar_path: Output path. Conventionally ``.tar`` for plain or
                ``.tar.gz`` when ``gzip=True``.
            gzip: When ``True``, stream the tar through a gzip encoder so the
                output is a ``.tar.gz``. Default ``False`` (plain tar).

        Returns:
            Self for fluent chaining.
        """
        coro = _call_original_method(
            self._async, "export_tar", tar_path, gzip=gzip
        )
        self._async = _loop_manager.run_sync(coro)
        return self

    def export_empty(self, path: str) -> "SyncBundleBuilder":
        """Export this bundle's *structure* to a new empty bundle at ``path``.

        Strips data-containing operations (ATTACH, DETACH, REPLACE, DELETE,
        UPDATE, INDEX rows) but preserves sources, indexes, views, column
        operations, and the EXPECTED SCHEMA on each CREATE SOURCE — so a
        recipient can ``FETCH`` and immediately query / index the data.

        Equivalent to the SQL ``EXPORT EMPTY TO '<path>'`` command. The
        original bundle on disk is not modified.

        Returns:
            Self for fluent chaining.
        """
        coro = _call_original_method(self._async, "export_empty", path)
        self._async = _loop_manager.run_sync(coro)
        return self


# ======================== Factory Functions ========================


def create(path: str = "", config: Optional[Any] = None) -> SyncBundleBuilder:
    """Create a new Bundle synchronously.

    Creates an empty bundle at the specified path. Use attach() to add data.

    Args:
        path: Optional path for bundle storage (default: random memory location)
        config: Optional configuration dict for cloud storage settings

    Returns:
        SyncBundleBuilder ready for immediate use

    Example:
        >>> import bundlebase.sync as bb
        >>> c = bb.create()
        >>> c.attach("data.parquet")
        >>> df = c.to_pandas()

        >>> # With config:
        >>> config = {"region": "us-west-2"}
        >>> c = dc.create("s3://bucket/", config=config)

    Raises:
        ValueError: If path is invalid
    """
    from bundlebase import _bundlebase

    # Call the underlying async create function directly (returns coroutine)
    async def _create_async():
        return await _bundlebase.create(path, config)

    async_bundle = _loop_manager.run_sync(_create_async())
    return SyncBundleBuilder(async_bundle)


def open(path: str, config: Optional[Any] = None) -> SyncBundle:
    """Open an existing Bundle synchronously.

    Loads a previously saved bundle from disk.

    Args:
        path: Path to the saved bundle
        config: Optional configuration dict for cloud storage settings

    Returns:
        SyncBundle (read-only) with the loaded operations

    Example:
        >>> import bundlebase.sync as bb
        >>> c = bb.open("/path/to/bundle")
        >>> df = c.to_pandas()

        >>> # With config:
        >>> config = {"region": "us-west-2"}
        >>> c = dc.open("s3://bucket/container", config=config)

    Raises:
        ValueError: If bundle cannot be loaded
    """
    from bundlebase import _bundlebase

    # Call the underlying async open function directly (returns coroutine)
    async def _open_async():
        return await _bundlebase.open(path, config)

    async_bundle = _loop_manager.run_sync(_open_async())
    return SyncBundle(async_bundle)


def upgrade_bundle(path: str, config: Optional[Any] = None) -> None:
    """Upgrade a bundle's format version to the current bundlebase version.

    Use this when opening a bundle fails due to a version mismatch.

    Args:
        path: Path or URL to the bundle to upgrade
        config: Optional configuration dict for cloud storage settings

    Example:
        >>> import bundlebase.sync as bb
        >>> bb.upgrade_bundle("/path/to/bundle")

    Raises:
        ValueError: If bundle cannot be found or upgraded
    """
    from bundlebase import _bundlebase

    async def _upgrade_async():
        return await _bundlebase.upgrade_bundle(path, config)

    _loop_manager.run_sync(_upgrade_async())


def stream_batches(bundle: SyncBundle) -> Any:
    """Stream RecordBatches from a bundle synchronously, one at a time.

    Drives the async iterator one ``__anext__`` per yield, so memory
    stays bounded by a single batch.

    Args:
        bundle: SyncBundle to stream from

    Yields:
        pyarrow.RecordBatch objects

    Example:
        >>> import bundlebase.sync as bb
        >>> c = bb.create().attach("data.parquet")
        >>> for batch in bb.stream_batches(c):
        ...     print(f"Processing {batch.num_rows} rows")

    Raises:
        ValueError: If streaming fails
    """
    import bundlebase

    async_iter = bundlebase.stream_batches(bundle._async).__aiter__()

    async def _next_batch():
        try:
            return (False, await async_iter.__anext__())
        except StopAsyncIteration:
            return (True, None)

    while True:
        done, batch = _loop_manager.run_sync(_next_batch())
        if done:
            return
        yield batch
