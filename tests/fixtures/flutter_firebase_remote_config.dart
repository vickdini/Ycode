import 'package:firebase_core/firebase_core.dart';
import 'package:firebase_remote_config/firebase_remote_config.dart';
import 'package:flutter/material.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(RemoteConfigProbe(result: probe()));
}

// In-app defaults only: the probe never fetches, so nothing reaches Google.
const defaults = <String, dynamic>{
  'welcome': 'Hello from defaults',
  'feature_enabled': true,
  'max_items': 42,
  'ratio': 0.75,
};

// Initializes Firebase from the bundle's GoogleService-Info.plist, sets the
// Remote Config defaults, reads them back, and prints one `ycode-probe:` line
// that tests/flutter_firebase_remote_config.py checks.
Future<String> probe() async {
  await WidgetsBinding.instance.endOfFrame;
  await Firebase.initializeApp();
  final config = FirebaseRemoteConfig.instance;
  await config.setConfigSettings(RemoteConfigSettings(
    fetchTimeout: const Duration(seconds: 10),
    minimumFetchInterval: const Duration(hours: 1),
  ));
  await config.setDefaults(defaults);
  final activated = await config.activate();
  final keys = config.getAll().keys.toList()..sort();
  final welcome = config.getValue('welcome');
  final missing = config.getValue('missing');
  final lines = [
    'welcome=${config.getString('welcome')} source=${welcome.source.name}',
    'feature_enabled=${config.getBool('feature_enabled')} '
        'max_items=${config.getInt('max_items')} ratio=${config.getDouble('ratio')}',
    'missing="${config.getString('missing')}" source=${missing.source.name}',
    'keys=${keys.join(',')} activated=$activated '
        'status=${config.lastFetchStatus.name} '
        'timeout=${config.settings.fetchTimeout.inSeconds} '
        'interval=${config.settings.minimumFetchInterval.inSeconds}',
  ];
  final result = 'Remote Config OK\n${lines.join('\n')}';
  // ignore: avoid_print
  print('ycode-probe: ${result.replaceAll('\n', ' | ')}');
  return result;
}

class RemoteConfigProbe extends StatelessWidget {
  const RemoteConfigProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Remote Config probe')),
        body: Padding(
          padding: const EdgeInsets.all(16),
          child: Center(
            child: FutureBuilder<String>(
              future: result,
              builder: (context, snapshot) {
                if (snapshot.hasError) {
                  // ignore: avoid_print
                  print('ycode-probe: error ${snapshot.error}');
                }
                return Text(
                  snapshot.data ??
                      (snapshot.hasError ? 'Error: ${snapshot.error}' : 'Loading'),
                  textAlign: TextAlign.center,
                );
              },
            ),
          ),
        ),
      ),
    );
  }
}
