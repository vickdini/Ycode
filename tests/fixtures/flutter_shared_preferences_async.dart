import 'package:flutter/material.dart';
import 'package:shared_preferences/shared_preferences.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(PreferencesProbe(result: probe()));
}

Future<String> probe() async {
  // Start after the first Flutter frame. The raster thread may present the
  // completed result in its first or second captured frame.
  await WidgetsBinding.instance.endOfFrame;
  final prefs = SharedPreferencesAsync();
  final launches = (await prefs.getInt('launches') ?? 0) + 1;
  Future<void> populate() async {
    await prefs.setInt('launches', launches);
    await prefs.setString('name', 'Ycode');
    await prefs.setDouble('ratio', 2.5);
    await prefs.setBool('enabled', true);
    await prefs.setStringList('tags', ['a', 'b', 'c']);
  }

  await populate();
  await prefs.setString('doomed', 'gone soon');
  await prefs.remove('doomed');
  final filtered = await prefs.getAll(allowList: {'name', 'enabled', 'absent'});
  if (filtered.length != 2 ||
      filtered['name'] != 'Ycode' ||
      filtered['enabled'] != true) {
    throw StateError('Mismatched allow-list results: $filtered');
  }
  await prefs.setString('clear-me', 'temporary');
  await prefs.clear(allowList: {'clear-me', 'absent'});
  if (await prefs.getString('clear-me') != null) {
    throw StateError('Allow-list clear did not remove its selected key');
  }
  final keys = await prefs.getKeys(allowList: {'name', 'enabled', 'absent'});
  if (keys.length != 2 || !keys.contains('name') || !keys.contains('enabled')) {
    throw StateError('Mismatched allow-list keys: $keys');
  }
  await prefs.clear();
  if ((await prefs.getAll()).isNotEmpty) {
    throw StateError('Unfiltered clear left preferences behind');
  }
  await populate();
  final all = await prefs.getAll();
  if (all['name'] != 'Ycode' ||
      all['ratio'] != 2.5 ||
      all['enabled'] != true ||
      (all['tags'] as List?)?.join(',') != 'a,b,c' ||
      all.length != 5 ||
      all.containsKey('doomed') ||
      await prefs.getInt('launches') != launches) {
    throw StateError('Mismatched async preferences: $all');
  }
  return 'Prefs OK\n'
      'name=${all['name']} enabled=${all['enabled']}\n'
      'ratio=${all['ratio']} tags=${(all['tags'] as List).join(',')}\n'
      'Launches: $launches';
}

class PreferencesProbe extends StatelessWidget {
  const PreferencesProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Async preferences probe')),
        body: Center(
          child: FutureBuilder<String>(
            future: result,
            builder: (context, snapshot) {
              return Text(
                snapshot.data ??
                    (snapshot.hasError
                        ? 'Error: ${snapshot.error}'
                        : 'Loading'),
              );
            },
          ),
        ),
      ),
    );
  }
}
