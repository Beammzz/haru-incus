import 'package:flutter_test/flutter_test.dart';
import 'package:incusui/features/dashboard/data/measure.dart';
import 'package:incusui/features/dashboard/data/scrape_config.dart';
import 'package:yaml/yaml.dart';

void main() {
  test('the network scale is a round number above the highest value', () {
    double top(double bytes) => Measure.network.scale(bytes);
    expect(top(0), 100 * 1024);
    expect(top(101 * 1024), 200 * 1024);
    expect(top(600 * 1024), 1024 * 1024);
    expect(top(1.2 * 1024 * 1024), 2 * 1024 * 1024);
    expect(top(51.0 * 1024 * 1024), 100 * 1024 * 1024);
    expect(top(1001.0 * 1024 * 1024), 1024 * 1024 * 1024);
    for (var bytes = 1.0; bytes < 1e12; bytes *= 1.7) {
      expect(top(bytes), greaterThanOrEqualTo(bytes));
    }
    expect(Measure.cpu.scale(.2), 1);
  });

  test('a graph leaves gaps out of its numbers', () {
    final graph = Graph([.2, null, .4], [.3, null, .9]);
    expect(graph.average, closeTo(.3, 1e-9));
    expect(graph.highest, .9);
    expect(Graph([null], [null]).isEmpty, isTrue);
  });

  test('the scrape config is YAML with the hub in it', () {
    final text = scrapeConfig(Uri.parse('https://incus.example.com:8443/'));
    final job = ((loadYaml(text) as YamlMap)['scrape_configs'] as YamlList)[0];
    expect(job['scheme'], 'https');
    expect(job['static_configs'][0]['targets'], ['incus.example.com:8443']);
    expect(job['authorization']['credentials'], isNotEmpty);
  });
}
