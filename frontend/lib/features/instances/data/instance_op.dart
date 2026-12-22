/// Something the app does to an instance through a hub job.
enum InstanceOp {
  start('Start'),
  stop('Stop'),
  forceStop('Force stop'),
  restart('Restart'),
  update('Update'),
  rollback('Roll back'),
  delete('Delete'),
  createSnapshot('Create snapshot'),
  restoreSnapshot('Restore snapshot'),
  deleteSnapshot('Delete snapshot');

  const InstanceOp(this.label);

  final String label;

  /// Whether it swaps versions of an OCI container, which changes their marks.
  bool get isSwap => this == update || this == rollback;
}
