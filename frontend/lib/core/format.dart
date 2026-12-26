/// "just now", "5 min ago", "3 h ago", "2 days ago" for a unix time.
String ago(int unixSeconds, {DateTime? now}) {
  final then = DateTime.fromMillisecondsSinceEpoch(unixSeconds * 1000);
  final seconds = (now ?? DateTime.now()).difference(then).inSeconds;
  if (seconds < 60) return 'just now';
  if (seconds < 3600) return '${seconds ~/ 60} min ago';
  if (seconds < 86400) return '${seconds ~/ 3600} h ago';
  final days = seconds ~/ 86400;
  return days == 1 ? '1 day ago' : '$days days ago';
}

/// `512 B`, `1.5 GiB`.
String formatBytes(int bytes) {
  if (bytes < 1024) return '$bytes B';
  const units = ['KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
  var value = bytes / 1024;
  var unit = 0;
  // 1023.95 would round to "1024.0".
  while (value >= 1023.95 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return '${value.toStringAsFixed(1)} ${units[unit]}';
}

/// Who has a thing: `web1, profile default`, or a dash.
String usedBy(List<String> instances, List<String> profiles) {
  final all = [...instances, for (final name in profiles) 'profile $name'];
  return all.isEmpty ? '—' : all.join(', ');
}

/// `5 min`, `3 h 5 min`, `2 d 4 h`.
String formatDuration(Duration d) {
  if (d.inMinutes < 1) return 'under a minute';
  if (d.inHours < 1) return '${d.inMinutes} min';
  if (d.inDays < 1) return '${d.inHours} h ${d.inMinutes % 60} min';
  return '${d.inDays} d ${d.inHours % 24} h';
}

/// Local `2026-12-20 12:55` for a unix time.
String formatDate(int unixSeconds) {
  final t = DateTime.fromMillisecondsSinceEpoch(unixSeconds * 1000);
  return '${formatDay(unixSeconds)} ${_two(t.hour)}:${_two(t.minute)}';
}

/// Local `2026-12-20` for a unix time.
String formatDay(int unixSeconds) {
  final t = DateTime.fromMillisecondsSinceEpoch(unixSeconds * 1000);
  return '${t.year}-${_two(t.month)}-${_two(t.day)}';
}

/// Local `09:41:07` for a unix time.
String formatTime(int unixSeconds) {
  final t = DateTime.fromMillisecondsSinceEpoch(unixSeconds * 1000);
  return '${_two(t.hour)}:${_two(t.minute)}:${_two(t.second)}';
}

String _two(int n) => n.toString().padLeft(2, '0');
