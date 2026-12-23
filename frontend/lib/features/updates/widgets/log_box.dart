import 'package:material_ui/material_ui.dart';

import '../../cloud_init/widgets/setting_field.dart' show codeStyle;

// Dark in both themes, like the terminal.
final _style = codeStyle.copyWith(fontSize: 12, color: const Color(0xFFCCCCCC));
final _decoration = BoxDecoration(
  color: const Color(0xFF1E1E1E),
  borderRadius: BorderRadius.circular(8),
);

/// Short output of a program, in full height.
class LogText extends StatelessWidget {
  const LogText(this.text, {super.key});

  final String text;

  @override
  Widget build(BuildContext context) => Container(
    width: double.infinity,
    padding: const EdgeInsets.all(12),
    decoration: _decoration,
    child: SelectableText(text, style: _style),
  );
}

/// Long output of a program, in a box of its own that scrolls. It starts at its
/// end and stays there while [text] grows. Scrolled up, it keeps what is on
/// screen until it is at the end again.
class LogBox extends StatefulWidget {
  const LogBox(this.text, {super.key});

  final String text;

  @override
  State<LogBox> createState() => _LogBoxState();
}

class _LogBoxState extends State<LogBox> {
  final _scroll = ScrollController();
  late List<String> _lines = widget.text.split('\n');
  bool _atEnd = true;

  @override
  void initState() {
    super.initState();
    _scroll.addListener(_onScroll);
  }

  @override
  void didUpdateWidget(LogBox old) {
    super.didUpdateWidget(old);
    if (_atEnd && widget.text != old.text) _lines = widget.text.split('\n');
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  void _onScroll() {
    // The list is reversed: 0 is its end.
    final atEnd = _scroll.offset < 8;
    if (atEnd == _atEnd) return;
    setState(() {
      _atEnd = atEnd;
      if (atEnd) _lines = widget.text.split('\n');
    });
  }

  @override
  Widget build(BuildContext context) => Container(
    width: double.infinity,
    constraints: const BoxConstraints(maxHeight: 320),
    clipBehavior: Clip.antiAlias,
    decoration: _decoration,
    child: Stack(
      children: [
        SelectionArea(
          child: ListView.builder(
            key: const ValueKey('log-lines'),
            controller: _scroll,
            // Built from the end, so it starts and stays there.
            reverse: true,
            shrinkWrap: true,
            primary: false,
            padding: const EdgeInsets.all(12),
            itemCount: _lines.length,
            itemBuilder: (_, i) =>
                Text(_lines[_lines.length - 1 - i], style: _style),
          ),
        ),
        if (!_atEnd)
          Positioned(
            right: 12,
            bottom: 12,
            child: IconButton.filledTonal(
              key: const ValueKey('log-end'),
              tooltip: 'Go to the end',
              icon: const Icon(Icons.arrow_downward),
              onPressed: () => _scroll.jumpTo(0),
            ),
          ),
      ],
    ),
  );
}
