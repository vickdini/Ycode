import 'package:flutter/material.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(SecureStorageProbe(result: probe()));
}

// The default service and accessibility, as most apps use the plugin.
const storage = FlutterSecureStorage();

// A second keychain service with a different accessibility class. Its items
// must stay out of the default service's reads and deletes.
const other = FlutterSecureStorage(
  iOptions: IOSOptions(
    accountName: 'ycode_other_service',
    accessibility: KeychainAccessibility.first_unlock,
  ),
);

Future<String> probe() async {
  // Start after the first Flutter frame. The raster thread may present the
  // completed result in its first or second captured frame.
  await WidgetsBinding.instance.endOfFrame;
  // Counts launches, so a persisted app container shows 2 on the next run.
  final launches = int.parse(await storage.read(key: 'launches') ?? '0') + 1;
  await storage.write(key: 'launches', value: '$launches');
  await storage.write(key: 'name', value: 'Ycode');
  // The second write finds the existing item and updates it in place.
  await storage.write(key: 'token', value: 'first');
  await storage.write(key: 'token', value: 'second');
  await storage.write(key: 'doomed', value: 'gone soon');
  await storage.delete(key: 'doomed');
  await other.write(key: 'name', value: 'other');

  final all = await storage.readAll();
  final keys = all.keys.toList()..sort();
  final otherName = await other.read(key: 'name');
  final hasName = await storage.containsKey(key: 'name');
  final hasDoomed = await storage.containsKey(key: 'doomed');
  await other.deleteAll();
  final otherLeft = await other.readAll();
  final name = await storage.read(key: 'name');
  final missing = await storage.read(key: 'missing');

  final failures = <String>[
    if (keys.join(',') != 'launches,name,token') 'keys=$keys',
    if (all['name'] != 'Ycode') 'name=${all['name']}',
    if (all['token'] != 'second') 'token=${all['token']}',
    if (all['launches'] != '$launches') 'launches=${all['launches']}',
    if (otherName != 'other') 'other=$otherName',
    if (!hasName) 'containsKey(name)=false',
    if (hasDoomed) 'containsKey(doomed)=true',
    if (otherLeft.isNotEmpty) 'otherLeft=$otherLeft',
    if (name != 'Ycode') 'name after deleteAll=$name',
    if (missing != null) 'missing=$missing',
  ];
  if (failures.isNotEmpty) {
    throw StateError('Mismatched keychain: ${failures.join(', ')}');
  }
  return 'Keychain OK\n'
      'name=$name token=${all['token']} '
      'doomed=${hasDoomed ? 'kept' : 'removed'}\n'
      'keys=${keys.join(',')} other=${otherLeft.isEmpty ? 'cleared' : 'kept'}\n'
      'Launches: $launches';
}

class SecureStorageProbe extends StatelessWidget {
  const SecureStorageProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Secure storage probe')),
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
