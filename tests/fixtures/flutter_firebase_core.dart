import 'package:firebase_core/firebase_core.dart';
import 'package:flutter/material.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(FirebaseCoreProbe(result: probe()));
}

// The secondary app's options, as `flutterfire configure` would write them to
// firebase_options.dart. The project is made up: nothing here reaches Google.
const secondaryOptions = FirebaseOptions(
  apiKey: 'AIzaSyYcodeFakeKeyForTests0000000000000',
  appId: '1:123456789012:ios:0123456789abcdef012345',
  messagingSenderId: '123456789012',
  projectId: 'ycode-fake-secondary',
  storageBucket: 'ycode-fake-secondary.appspot.com',
  iosBundleId: 'com.example.ycodeFirebaseCoreFixture',
);

String describe(FirebaseApp app) {
  final o = app.options;
  return 'app=${app.name} project=${o.projectId} appId=${o.appId} '
      'apiKey=${o.apiKey} sender=${o.messagingSenderId} '
      'bucket=${o.storageBucket} bundle=${o.iosBundleId} '
      'collection=${app.isAutomaticDataCollectionEnabled}';
}

// Initializes the default app from the bundle's GoogleService-Info.plist and a
// second app from explicit options, then prints one `ycode-probe:` line that
// tests/flutter_firebase_core.py checks.
Future<String> probe() async {
  await WidgetsBinding.instance.endOfFrame;
  final defaultApp = await Firebase.initializeApp();
  final secondary = await Firebase.initializeApp(name: 'secondary', options: secondaryOptions);
  // Initializing the same app again returns it.
  final again = await Firebase.initializeApp(name: 'secondary', options: secondaryOptions);
  await secondary.setAutomaticDataCollectionEnabled(false);
  final names = Firebase.apps.map((app) => app.name).toList()..sort();
  final failures = <String>[
    if (again.name != 'secondary') 'reinitialized=${again.name}',
    if (Firebase.app().name != defaultFirebaseAppName) 'default=${Firebase.app().name}',
    if (names.length != 2) 'apps=$names',
    if (secondary.isAutomaticDataCollectionEnabled) 'collection not disabled',
  ];
  await secondary.delete();
  final left = Firebase.apps.map((app) => app.name).toList();
  if (left.length != 1) failures.add('after delete=$left');
  final lines = [
    describe(defaultApp),
    describe(secondary),
    'apps=${names.join(',')} after delete=${left.join(',')}',
  ];
  final result = failures.isEmpty
      ? 'Firebase OK\n${lines.join('\n')}'
      : 'Firebase mismatch: ${failures.join(', ')}\n${lines.join('\n')}';
  // ignore: avoid_print
  print('ycode-probe: ${result.replaceAll('\n', ' | ')}');
  return result;
}

class FirebaseCoreProbe extends StatelessWidget {
  const FirebaseCoreProbe({super.key, required this.result});

  final Future<String> result;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      home: Scaffold(
        appBar: AppBar(title: const Text('Firebase probe')),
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
