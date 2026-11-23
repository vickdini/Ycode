import 'package:flutter/material.dart';
import 'package:shared_preferences/shared_preferences.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(PreferencesProbe(result: probe()));
}

Future<String> probe() async {
  // Start after the first frame, which shows "Loading", so the result always
  // arrives in the second frame however long the first one takes.
  await WidgetsBinding.instance.endOfFrame;
  final prefs = await SharedPreferences.getInstance();
  // Counts launches, so a persisted app container shows 2 on the next run.
  final launches = (prefs.getInt('launches') ?? 0) + 1;
  await prefs.setInt('launches', launches);
  await prefs.setString('name', 'Ycode');
  await prefs.setInt('answer', 42);
  await prefs.setBool('enabled', true);
  await prefs.setDouble('ratio', 2.5);
  await prefs.setStringList('tags', ['a', 'b', 'c']);
  await prefs.setString('doomed', 'gone soon');
  await prefs.remove('doomed');

  // Drop the cached values and read everything back from UserDefaults.
  await prefs.reload();
  final again = await SharedPreferences.getInstance();
  final failures = <String>[
    if (again.getString('name') != 'Ycode') 'name=${again.getString('name')}',
    if (again.getInt('answer') != 42) 'answer=${again.getInt('answer')}',
    if (again.getBool('enabled') != true) 'enabled=${again.getBool('enabled')}',
    if (again.getDouble('ratio') != 2.5) 'ratio=${again.getDouble('ratio')}',
    if (again.getStringList('tags')?.join(',') != 'a,b,c')
      'tags=${again.getStringList('tags')}',
    if (again.containsKey('doomed')) 'doomed=${again.get('doomed')}',
    if (again.getInt('launches') != launches) 'launches=${again.get('launches')}',
  ];
  if (failures.isNotEmpty) {
    throw StateError('Mismatched preferences: ${failures.join(', ')}');
  }
  return 'Prefs OK\n'
      'name=${again.getString('name')} answer=${again.getInt('answer')} '
      'enabled=${again.getBool('enabled')}\n'
      'ratio=${again.getDouble('ratio')} '
      'tags=${again.getStringList('tags')!.join(',')} '
      'doomed=${again.containsKey('doomed') ? 'kept' : 'removed'}\n'
      'Launches: ${again.getInt('launches')}';
}

class PreferencesProbe extends StatelessWidget {
  const PreferencesProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Shared preferences probe')),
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
