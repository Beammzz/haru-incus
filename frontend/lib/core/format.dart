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
