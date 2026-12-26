import 'dart:js_interop';

@JS('addEventListener')
external void _add(String type, JSFunction listener);

@JS('removeEventListener')
external void _remove(String type, JSFunction listener);

extension type _Event(JSObject _) implements JSObject {
  external void preventDefault();
}

/// The browser shows a question of its own; the page can't choose the text.
/// One and the same each time, so that adding it twice does nothing.
final JSFunction _listener = ((_Event event) => event.preventDefault()).toJS;

void askBeforeUnload(bool on) =>
    on ? _add('beforeunload', _listener) : _remove('beforeunload', _listener);

final JSFunction _upload = ((_Event event) => event.preventDefault()).toJS;

void askBeforeUploadLost(bool on) =>
    on ? _add('beforeunload', _upload) : _remove('beforeunload', _upload);
