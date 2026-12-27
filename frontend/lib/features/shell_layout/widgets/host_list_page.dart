import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../../api/incus_ui_api.dart';
import '../../../core/api.dart';
import '../../../core/choice.dart';
import '../../../core/section.dart';
import '../../../core/theme.dart';
import '../../../core/tokens.dart';
import '../../../core/usage_bar.dart';
import '../../hosts/data/host_view.dart';
import 'page_header.dart';
import 'route_tabs.dart';
import 'shell_layout.dart' show isWide;

/// What one host has said.
typedef HostRead<T> = ({HostSummary host, AsyncValue<T> state});

/// Of [hosts], those a page over all hosts is about: the one [wanted] in its
/// URL, or all if there is no such host. Only the [online] ones can be asked.
({String? chosen, List<HostSummary> online, List<HostSummary> absent})
pickHosts(List<HostSummary> hosts, String? wanted) {
  final chosen = hosts.any((h) => h.id == wanted) ? wanted : null;
  final about = hosts.where((h) => chosen == null || h.id == chosen);
  return (
    chosen: chosen,
    online: [...about.where((h) => h.isOnline)],
    absent: [...about.where((h) => !h.isOnline)],
  );
}

/// A page with one list over all hosts and a host filter. Each host is read by
/// itself: a slow or failing one never holds up or hides the others' rows.
class HostListPage<T> extends StatelessWidget {
  const HostListPage({
    super.key,
    required this.title,
    required this.hosts,
    required this.wanted,
    required this.reads,
    required this.onHost,
    required this.onRetry,
    required this.onRetryHosts,
    this.actions = const [],
    this.tabs,
    this.above,
    required this.list,
    required this.empty,
  });

  final String title;
  final AsyncValue<List<HostSummary>> hosts;

  /// The `host` of the URL.
  final String? wanted;

  /// Those of [pickHosts]'s online hosts.
  final List<HostRead<T>> reads;

  /// Another host was picked; null is all of them.
  final ValueChanged<String?> onHost;

  /// Read this host again.
  final ValueChanged<String> onRetry;
  final VoidCallback onRetryHosts;

  /// Beside the title.
  final List<Widget> actions;

  /// Under the title.
  final Widget? tabs;

  /// Over the list, also when that is empty.
  final Widget? above;

  /// The rows of what the hosts have said; null if there are none.
  final Widget? list;

  /// What to say instead of no rows.
  final String empty;

  @override
  Widget build(BuildContext context) {
    final edge = pageEdge(context);
    final wide = isWide(context);
    final all = hosts.value;
    final picked = pickHosts(all ?? const [], wanted);
    // Back to where a phone came from.
    final back = picked.chosen == null ? '/hosts' : hostPath(picked.chosen!);
    final muted = TextStyle(
      color: Theme.of(context).colorScheme.onSurfaceVariant,
    );
    Widget padded(Widget child) => SliverPadding(
      padding: EdgeInsets.fromLTRB(edge, 0, edge, Space.md),
      sliver: SliverToBoxAdapter(child: child),
    );
    final loading = reads.any((r) => r.state.isLoading && !r.state.hasValue);
    // Only then is it known that there is nothing.
    final complete = reads.every((r) => r.state.hasValue && !r.state.hasError);
    final nothing = all == null
        ? null
        : all.isEmpty
        ? 'No hosts yet.'
        : reads.isEmpty
        ? (picked.chosen == null ? 'No host is online.' : null)
        : list == null && complete
        ? empty
        : null;
    final page = CustomScrollView(
      slivers: [
        SliverToBoxAdapter(
          child: PageHeader(
            title: title,
            actions: actions,
            back: wide
                ? null
                : IconButton(
                    key: const ValueKey('back'),
                    tooltip: picked.chosen == null ? 'All hosts' : 'The host',
                    icon: const Icon(Icons.arrow_back),
                    onPressed: () => context.go(back),
                  ),
          ),
        ),
        if (tabs case final tabs?) SliverToBoxAdapter(child: tabs),
        if (all == null)
          padded(
            hosts.hasError
                ? _Failed(
                    "Couldn't load hosts: ${errorMessage(hosts.error!)}",
                    onRetry: onRetryHosts,
                  )
                : const LinearProgressIndicator(),
          )
        else ...[
          SliverPadding(
            padding: EdgeInsets.fromLTRB(edge, Space.md, edge, Space.md),
            sliver: SliverToBoxAdapter(
              child: Align(
                alignment: Alignment.centerLeft,
                child: SizedBox(
                  width: wide ? _filterWidth : double.infinity,
                  child: Choice<String?>(
                    key: const ValueKey('filter-host'),
                    value: picked.chosen,
                    items: {
                      null: 'All hosts',
                      for (final h in all) h.id: h.name,
                    },
                    onChanged: onHost,
                  ),
                ),
              ),
            ),
          ),
          if (picked.absent.isNotEmpty)
            padded(
              Text(
                'Not shown: ${picked.absent.map(_why).join(', ')}',
                style: muted,
              ),
            ),
          for (final (:host, :state) in reads)
            if (state.hasError && !state.isLoading)
              padded(
                _Failed(
                  "Couldn't load ${host.name}: ${errorMessage(state.error!)}",
                  onRetry: () => onRetry(host.id),
                ),
              ),
          if (loading) padded(const LinearProgressIndicator()),
          // Keyed: it keeps its state when what is over it comes and goes.
          if (above case final above?)
            KeyedSubtree(key: const ValueKey('above'), child: padded(above)),
          if (list case final list?) padded(list),
          if (nothing != null)
            SliverFillRemaining(
              hasScrollBody: false,
              child: Center(
                child: Padding(
                  padding: const EdgeInsets.all(Space.lg),
                  child: Text(nothing),
                ),
              ),
            ),
        ],
      ],
    );
    return wide ? page : PageBack(toFirstTab: null, list: back, child: page);
  }

  static String _why(HostSummary host) => switch (host.status) {
    HostStatusError() => '${host.name} has an error',
    _ => '${host.name} is ${host.statusText.toLowerCase()}',
  };
}

const _filterWidth = 200.0;

class _Failed extends StatelessWidget {
  const _Failed(this.why, {required this.onRetry});

  final String why;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) => Row(
    spacing: Space.sm,
    children: [
      Expanded(
        child: Text(
          why,
          style: TextStyle(color: Theme.of(context).colorScheme.error),
        ),
      ),
      TextButton(onPressed: onRetry, child: const Text('Try again')),
    ],
  );
}

/// One line of a row's menu. With [off] it can't be picked, and says why.
PopupMenuItem<VoidCallback> rowAction(
  BuildContext context,
  String key,
  String label,
  VoidCallback run, {
  String? off,
}) => PopupMenuItem(
  key: ValueKey(key),
  value: run,
  enabled: off == null,
  child: Column(
    mainAxisSize: MainAxisSize.min,
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      Text(label),
      if (off != null) Text(off, style: Theme.of(context).textTheme.bodySmall),
    ],
  ),
);

/// A column of [ListedRows].
class ListedColumn {
  const ListedColumn(this.title, {this.mono = false, this.width = 220});

  final String title;
  final bool mono;

  /// The most that a cell takes in the table.
  final double width;
}

/// One thing: [cells] in the order of the columns, the first its name. [id]
/// is its key.
typedef ListedRow = ({String id, List<String> cells});

/// A table (wide), or a card per row.
class ListedRows extends StatelessWidget {
  const ListedRows({
    super.key,
    required this.columns,
    required this.rows,
    this.bar,
    this.menu,
    this.onOpen,
  });

  final List<ListedColumn> columns;
  final List<ListedRow> rows;

  /// Under the text of a cell: how much of it is used (0 to 1), and what that
  /// is, for screen readers.
  final (double, String)? Function(int row, int column)? bar;

  /// What can be done with the row of this number.
  final Widget Function(int row)? menu;

  /// Opens the page of the row of this number, from its name or its card.
  final void Function(int row)? onOpen;

  @override
  Widget build(BuildContext context) {
    if (!isWide(context)) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: Space.md,
        children: [for (final (i, row) in rows.indexed) _card(i, row)],
      );
    }
    return Card(
      clipBehavior: Clip.antiAlias,
      child: LayoutBuilder(
        builder: (context, box) => SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: ConstrainedBox(
            constraints: BoxConstraints(minWidth: box.maxWidth),
            child: DataTable(
              columns: [
                for (final column in columns)
                  DataColumn(label: Text(column.title)),
                if (menu != null) const DataColumn(label: SizedBox.shrink()),
              ],
              rows: [
                for (final (at, row) in rows.indexed)
                  DataRow(
                    key: ValueKey(row.id),
                    cells: [
                      for (final (i, cell) in row.cells.indexed)
                        DataCell(
                          onTap: i == 0 && onOpen != null
                              ? () => onOpen!(at)
                              : null,
                          _Cell(
                            cell,
                            width: columns[i].width,
                            key: i == 0 ? ValueKey(row.id) : null,
                            bar: bar?.call(at, i),
                            style: !columns[i].mono
                                ? null
                                : i == 0
                                ? codeStyle.copyWith(fontWeight: Weights.strong)
                                : codeStyle,
                          ),
                        ),
                      if (menu != null) DataCell(menu!(at)),
                    ],
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _card(int at, ListedRow row) => Card(
    key: ValueKey(row.id),
    clipBehavior: Clip.antiAlias,
    child: InkWell(
      onTap: onOpen == null ? null : () => onOpen!(at),
      child: _cardBody(at, row),
    ),
  );

  Widget _cardBody(int at, ListedRow row) => Padding(
    padding: const EdgeInsets.all(Space.lg),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.xs,
      children: [
        Row(
          spacing: Space.sm,
          children: [
            Expanded(
              child: Text(
                row.cells.first,
                style: codeStyle.copyWith(
                  fontSize: FontSizes.body,
                  fontWeight: Weights.strong,
                ),
              ),
            ),
            ?menu?.call(at),
          ],
        ),
        for (final (i, cell) in row.cells.indexed.skip(1))
          if (bar?.call(at, i) case (final part, final label)?)
            UsageRow(
              label: columns[i].title,
              value: cell,
              part: part,
              barLabel: label,
            )
          else
            Fact(columns[i].title, cell, mono: columns[i].mono),
      ],
    ),
  );
}

/// On one line and not too wide; the whole text as a tooltip if it may be cut.
class _Cell extends StatelessWidget {
  const _Cell(
    this.text, {
    super.key,
    required this.width,
    this.style,
    this.bar,
  });

  final String text;
  final double width;
  final TextStyle? style;
  final (double, String)? bar;

  /// So many letters fit for sure.
  static const _fits = 20;

  @override
  Widget build(BuildContext context) {
    final line = Text(
      text,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: style,
    );
    final cell = ConstrainedBox(
      constraints: BoxConstraints(maxWidth: width),
      child: switch (bar) {
        null => line,
        (final part, final label) => IntrinsicWidth(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: Space.xs,
            children: [
              line,
              UsageBar(part, label: label),
            ],
          ),
        ),
      },
    );
    return text.length <= _fits ? cell : Tooltip(message: text, child: cell);
  }
}
