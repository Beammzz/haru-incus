import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/api/incus_ui_api.dart';
import 'package:incusui/features/instances/data/gpus.dart';

const _card = Gpu(name: 'Example GPU', pci: '0000:01:00.0');
const _phone = BuiltInGpu(driver: 'msm_dpu', renders: true);
const _display = BuiltInGpu(driver: 'simple-framebuffer', renders: false);

void main() {
  GpuChoice of(
    List<Gpu> onPci,
    List<BuiltInGpu>? builtIn, {
    bool isVm = false,
  }) => gpuChoice(onPci: onPci, builtIn: builtIn, isVm: isVm);

  test('a hub that does not say keeps every way open', () {
    final choice = of([], null);
    expect(choice.known, isFalse);
    expect(choice.usable, isTrue);
    expect(choice.all, 'All GPUs');
    expect(choice.note, isNull);
  });

  test('the one GPU of a phone is called by its driver', () {
    expect(of([], [_phone]).all, 'Built-in GPU (msm_dpu)');
    expect(of([], [_phone, _display]).all, 'Built-in GPU (msm_dpu)');
    expect(of([], [const BuiltInGpu(renders: true)]).all, 'Built-in GPU');
    expect(of([], [_phone]).note, isNull);
  });

  test('built-in ones beside others are listed in the note', () {
    final choice = of([_card], [_phone]);
    expect(choice.all, 'All GPUs');
    expect(choice.note, contains('Built-in GPU (msm_dpu)'));
    expect(choice.usable, isTrue);
  });

  test('a display that does not render is no GPU, but is told', () {
    final choice = of([], [_display]);
    expect(choice.usable, isFalse);
    expect(choice.note, contains('simple-framebuffer'));
    expect(of([], []).usable, isFalse);
    expect(of([_card], [_display]).note, isNull);
  });

  test('a VM can only have one on PCI', () {
    final choice = of([], [_phone], isVm: true);
    expect(choice.usable, isFalse);
    expect(choice.note, contains('VM'));
    expect(of([_card], [], isVm: true).usable, isTrue);
  });
}
