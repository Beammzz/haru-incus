final _newName = RegExp(r'^[a-zA-Z]([a-zA-Z0-9-]{0,57}[a-zA-Z0-9])?$');

/// Why [name] can't be that of a new instance; null if it can.
String? instanceNameError(String name) => _newName.hasMatch(name)
    ? null
    : '1 to 59 letters, digits or -, starting with a letter and not ending '
          'with -.';
