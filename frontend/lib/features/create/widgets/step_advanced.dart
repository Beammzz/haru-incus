import 'package:material_ui/material_ui.dart';

import '../../../core/form_fields.dart';
import '../../../core/section.dart';
import '../../../core/tokens.dart';
import '../data/create_extras.dart';
import '../data/create_form.dart';
import 'rows.dart';

/// Step 7: Boot, security and raw Incus config keys. Everything here is
/// optional and leaves profile defaults untouched when left blank.
class StepAdvanced extends StatelessWidget {
  const StepAdvanced({
    super.key,
    required this.mode,
    required this.fromIso,
    required this.extras,
    required this.errors,
    required this.onChanged,
  });

  final CreateMode mode;
  final bool fromIso;
  final CreateExtras extras;
  final Map<String, String> errors;
  final VoidCallback onChanged;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final noteStyle = theme.textTheme.bodySmall?.copyWith(
      color: theme.colorScheme.onSurfaceVariant,
    );
    final isVm = mode == CreateMode.vm;

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: Space.lg,
      children: [
        Section(
          title: 'Boot',
          children: [
            DropdownButtonFormField<String?>(
              key: const ValueKey('boot-autostart'),
              initialValue: extras.autostart,
              isExpanded: true,
              decoration: fieldDecoration('Autostart', null),
              items: const [
                DropdownMenuItem(child: Text('As in profile')),
                DropdownMenuItem(value: 'true', child: Text('On')),
                DropdownMenuItem(value: 'false', child: Text('Off')),
                DropdownMenuItem(
                  value: 'last-state',
                  child: Text('Last state'),
                ),
              ],
              onChanged: (value) {
                extras.autostart = value;
                onChanged();
              },
            ),
            LayoutBuilder(
              builder: (context, box) {
                final priority = TextFormField(
                  key: const ValueKey('boot-priority'),
                  initialValue: extras.autostartPriority,
                  decoration: fieldDecoration(
                    'Start priority (optional)',
                    errors['autostart.priority'],
                  ).copyWith(helperText: 'Higher numbers start first.'),
                  keyboardType: TextInputType.number,
                  autocorrect: false,
                  onChanged: (text) {
                    extras.autostartPriority = text;
                    onChanged();
                  },
                );
                final delay = TextFormField(
                  key: const ValueKey('boot-delay'),
                  initialValue: extras.autostartDelay,
                  decoration: fieldDecoration(
                    'Start delay in seconds (optional)',
                    errors['autostart.delay'],
                  ).copyWith(helperText: 'Wait before starting the next one.'),
                  keyboardType: TextInputType.number,
                  autocorrect: false,
                  onChanged: (text) {
                    extras.autostartDelay = text;
                    onChanged();
                  },
                );
                if (box.maxWidth >= Widths.dialogWide) {
                  return Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    spacing: Space.md,
                    children: [
                      Expanded(child: priority),
                      Expanded(child: delay),
                    ],
                  );
                }
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  spacing: Space.md,
                  children: [priority, delay],
                );
              },
            ),
          ],
        ),
        Section(
          title: 'Security',
          children: [
            if (!isVm) ...[
              _triState(
                fieldKey: 'security-nesting',
                label: 'Nesting',
                helper: 'Allows running containers or Docker inside.',
                value: extras.nesting,
                onChanged: (v) {
                  extras.nesting = v;
                  onChanged();
                },
              ),
              _triState(
                fieldKey: 'security-privileged',
                label: 'Privileged container',
                helper: extras.privileged == true
                    ? 'Gives container root access on the host; asks for a '
                          'fresh 6-digit code.'
                    : 'Not recommended unless required by the workload.',
                value: extras.privileged,
                onChanged: (v) {
                  extras.privileged = v;
                  onChanged();
                },
              ),
            ],
            _triState(
              fieldKey: 'security-delete-protection',
              label: 'Delete protection',
              helper: 'Blocks accidental deletion until turned off.',
              value: extras.deleteProtection,
              onChanged: (v) {
                extras.deleteProtection = v;
                onChanged();
              },
            ),
            if (isVm && !fromIso)
              _triState(
                fieldKey: 'security-secureboot',
                label: 'Secure Boot',
                helper: 'Overrides the image default for UEFI Secure Boot.',
                value: extras.secureBoot,
                onChanged: (v) {
                  extras.secureBoot = v;
                  onChanged();
                },
              ),
          ],
        ),
        Section(
          children: [
            RowList<RawConfigRow>(
              title: 'Raw config',
              what: 'config key',
              name: 'config',
              rows: extras.rawConfig,
              newRow: RawConfigRow.new,
              onChanged: onChanged,
              builder: (i, row, remove) => Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: Space.sm,
                children: [
                  Expanded(
                    flex: 2,
                    child: TextFormField(
                      key: ValueKey('config.$i.key'),
                      initialValue: row.key,
                      style: codeStyle,
                      decoration: fieldDecoration(
                        'Key',
                        errors['config.$i.key'],
                      ),
                      autocorrect: false,
                      enableSuggestions: false,
                      onChanged: (text) {
                        row.key = text;
                        onChanged();
                      },
                    ),
                  ),
                  Expanded(
                    flex: 3,
                    child: TextFormField(
                      key: ValueKey('config.$i.value'),
                      initialValue: row.value,
                      style: codeStyle,
                      decoration: fieldDecoration(
                        'Value',
                        errors['config.$i.value'],
                      ),
                      minLines: 1,
                      maxLines: 4,
                      autocorrect: false,
                      enableSuggestions: false,
                      onChanged: (text) {
                        row.value = text;
                        onChanged();
                      },
                    ),
                  ),
                  remove,
                ],
              ),
            ),
            Text(
              'Optional Incus config keys such as limits.cpu.allowance or '
              'raw.lxc. Keys that reach the host ask for a fresh 6-digit code.',
              style: noteStyle,
            ),
          ],
        ),
      ],
    );
  }

  Widget _triState({
    required String fieldKey,
    required String label,
    required String helper,
    required bool? value,
    required ValueChanged<bool?> onChanged,
  }) => DropdownButtonFormField<bool?>(
    key: ValueKey(fieldKey),
    initialValue: value,
    isExpanded: true,
    decoration: fieldDecoration(
      label,
      null,
    ).copyWith(helperText: helper, helperMaxLines: 2),
    items: const [
      DropdownMenuItem(child: Text('As in profile')),
      DropdownMenuItem(value: true, child: Text('On')),
      DropdownMenuItem(value: false, child: Text('Off')),
    ],
    onChanged: onChanged,
  );
}
