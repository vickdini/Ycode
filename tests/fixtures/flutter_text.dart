import 'package:flutter/material.dart';

void main() => runApp(const MaterialApp(home: TextSample()));

class TextSample extends StatefulWidget {
  const TextSample({super.key});

  @override
  State<TextSample> createState() => _TextSampleState();
}

class _TextSampleState extends State<TextSample> {
  String text = '';

  @override
  Widget build(BuildContext context) => Scaffold(
    body: Padding(
      padding: const EdgeInsets.all(24),
      child: Column(
        children: [
          TextField(
            onChanged: (value) => setState(() => text = value),
            decoration: const InputDecoration(labelText: 'Type here'),
          ),
          const SizedBox(height: 40),
          ColoredBox(
            color: text == 'Ycode' ? Colors.green : Colors.red,
            child: const SizedBox(width: 100, height: 100),
          ),
          Text(text),
        ],
      ),
    ),
  );
}
