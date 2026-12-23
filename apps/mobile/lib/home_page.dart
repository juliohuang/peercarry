import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';

import 'app_localizations.dart';
import 'app_theme.dart';
import 'client.dart';
import 'connection_client.dart';
import 'home_widgets.dart';
import 'login_assist_page.dart';
import 'login_assist_scanner.dart';
import 'main.dart';
import 'models.dart';

class HomePage extends StatefulWidget {
  const HomePage({super.key, this.pair = PairedConnection.pair});

  final Future<PairedConnection> Function(ConnectionTicket) pair;

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  final text = TextEditingController();

  PeerCarryClient? client;
  PairedConnection? paired;
  Hello? hello;
  List<Entry> entries = const [];
  String message = '';
  String? messageKey;
  bool busy = false;
  double? progress;
  int _generation = 0;
  int tab = 0;
  String filter = 'all';
  bool messageIsError = false;

  AppLocalizations get l10n => AppLocalizations.of(context);

  @override
  void dispose() {
    client?.dispose();
    text.dispose();
    super.dispose();
  }

  void noteKey(String key, {bool isError = false}) {
    if (mounted) {
      setState(() {
        message = '';
        messageKey = key;
        messageIsError = isError;
      });
    }
  }

  void disconnect() {
    _generation++;
    client?.dispose();
    client = null;
    paired = null;
    hello = null;
    entries = const [];
    message = '';
    messageKey = null;
    if (mounted) setState(() {});
  }

  Future<void> refreshEntries(PeerCarryClient current) async {
    final refreshed = await current.entries();
    if (mounted && identical(client, current)) {
      setState(() => entries = refreshed);
    }
  }

  Future<void> scanComputer() async {
    final value = await Navigator.of(context).push<String>(MaterialPageRoute(
        builder: (_) => const LoginAssistScanner(forTransfer: true)));
    if (!mounted || value == null) return;
    await pairComputer(value);
  }

  Future<void> pastePairing() async {
    final controller = TextEditingController();
    final value = await showDialog<String>(
        context: context,
        builder: (context) => AlertDialog(
                title: Text(l10n.text('enterPairingCode')),
                content: TextField(
                    controller: controller,
                    maxLines: 4,
                    autocorrect: false,
                    enableSuggestions: false,
                    enableIMEPersonalizedLearning: false,
                    decoration:
                        InputDecoration(hintText: l10n.text('pastePairing'))),
                actions: [
                  TextButton(
                      onPressed: () => Navigator.pop(context),
                      child: Text(l10n.text('cancel'))),
                  FilledButton(
                      onPressed: () => Navigator.pop(context, controller.text),
                      child: Text(l10n.text('next')))
                ]));
    // The dialog's text field is disposed after its closing animation.
    await Future<void>.delayed(const Duration(milliseconds: 250));
    controller.dispose();
    if (!mounted || value == null) return;
    await pairComputer(value);
  }

  Future<void> pairComputer(String value) async {
    ConnectionTicket ticket;
    try {
      ticket = ConnectionTicket.parse(value);
    } catch (_) {
      return noteKey('pairFailure', isError: true);
    }
    final confirmed = await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
                title:
                    Text(l10n.format('connectQuestion', {'host': ticket.host})),
                content: Text(l10n.text('pairingPrivacy')),
                actions: [
                  TextButton(
                      onPressed: () => Navigator.pop(context, false),
                      child: Text(l10n.text('cancel'))),
                  FilledButton(
                      onPressed: () => Navigator.pop(context, true),
                      child: Text(l10n.text('confirmPairing')))
                ]));
    if (!mounted || confirmed != true) return;
    disconnect();
    final generation = ++_generation;
    setState(() => busy = true);
    PairedConnection? connection;
    PeerCarryClient? candidate;
    try {
      connection = await widget.pair(ticket);
      candidate = connection.createClient();
      final connectedHello = await candidate.hello();
      final connectedEntries = await candidate.entries();
      if (!mounted || generation != _generation) {
        candidate.dispose();
        return;
      }
      paired = connection;
      client = candidate;
      hello = connectedHello;
      entries = connectedEntries;
      connection.route.addListener(() {
        if (mounted && identical(paired, connection)) setState(() {});
      });
      message = '';
      messageKey = 'pairSuccess';
      messageIsError = false;
      tab = 0;
    } catch (e) {
      candidate?.dispose();
      connection?.close();
      if (mounted && generation == _generation) {
        noteKey('pairFailure', isError: true);
      }
    } finally {
      if (mounted && generation == _generation) setState(() => busy = false);
    }
  }

  String get connectionLabel => switch (paired?.route.value) {
        ConnectionRoute.lan => l10n.text('lanConnection'),
        ConnectionRoute.relay => l10n.text('relayConnection'),
        null => l10n.text('connectionLost'),
      };

  Future<void> send() async {
    final current = client;
    final value = text.text;
    if (current == null) return noteKey('pleaseConnect');
    if (value.trim().isEmpty) return noteKey('enterText');
    if (mounted) setState(() => busy = true);
    try {
      await current.sendText(value);
      if (!mounted || !identical(client, current)) return;
      text.clear();
      noteKey('textSent');
      try {
        await refreshEntries(current);
      } catch (_) {
        noteKey('textSentHistoryFailed');
      }
    } catch (error) {
      noteKey('sendFailed', isError: true);
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> chooseFile() async {
    final current = client;
    if (current == null) return noteKey('pleaseConnect');
    if (!(hello?.capabilities.contains('mobile-upload-v1') ?? false)) {
      return noteKey('uploadCapability', isError: true);
    }
    if (mounted) {
      setState(() {
        busy = true;
        progress = 0;
      });
    }
    try {
      final file = await openFile();
      if (file == null || !mounted) return;
      await current.upload(file, onProgress: (sent, total) {
        if (mounted && identical(client, current)) {
          setState(() => progress = total == 0 ? 0 : sent / total);
        }
      });
      if (!mounted || !identical(client, current)) return;
      noteKey('fileUploaded');
      try {
        await refreshEntries(current);
      } catch (_) {
        noteKey('fileUploadedHistoryFailed');
      }
    } catch (error) {
      noteKey('uploadFailed', isError: true);
    } finally {
      if (mounted) {
        setState(() {
          busy = false;
          progress = null;
        });
      }
    }
  }

  Future<void> reload() async {
    final current = client;
    if (current == null || busy) return;
    setState(() => busy = true);
    try {
      await refreshEntries(current);
      if (mounted && identical(client, current)) noteKey('historyRefreshed');
    } catch (_) {
      noteKey('refreshFailed', isError: true);
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  void openLoginAssist() => Navigator.of(context)
      .push(MaterialPageRoute<void>(builder: (_) => const LoginAssistPage()));

  @override
  Widget build(BuildContext context) {
    final connected = client != null;
    final canUpload = hello?.capabilities.contains('mobile-upload-v1') ?? false;
    return Scaffold(
      appBar: AppBar(
        title: Row(mainAxisSize: MainAxisSize.min, children: [
          const Icon(Icons.link_rounded, color: CarryColors.forest, size: 30),
          const SizedBox(width: 8),
          Flexible(
            child: Text(l10n.text('appTitle'),
                style:
                    const TextStyle(fontSize: 19, fontWeight: FontWeight.w700)),
          ),
        ]),
        actions: [
          IconButton(
            icon: const Icon(Icons.language_rounded),
            tooltip: l10n.text('language'),
            onPressed: () => PeerCarryApp.openLanguagePicker(context),
          ),
          IconButton(
              icon: const Icon(Icons.phonelink_lock_outlined),
              tooltip: l10n.text('loginAssist'),
              onPressed: openLoginAssist),
          const SizedBox(width: 8),
        ],
      ),
      body: SafeArea(
        top: false,
        bottom: false,
        child: Align(
          alignment: Alignment.topCenter,
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 640),
            child: ListView(
              key: ValueKey(tab),
              keyboardDismissBehavior: ScrollViewKeyboardDismissBehavior.onDrag,
              padding: const EdgeInsets.fromLTRB(20, 12, 20, 28),
              children: [
                if (tab == 0)
                  TransferTab(
                    connected: connected,
                    canUpload: canUpload,
                    busy: busy,
                    progress: progress,
                    message: message,
                    messageKey: messageKey,
                    messageIsError: messageIsError,
                    hostName: hello?.host,
                    connectionLabel: connectionLabel,
                    textController: text,
                    entries: entries,
                    filter: filter,
                    onOpenDevices: () => setState(() => tab = 1),
                    onDraftChanged: () => setState(() {}),
                    onChooseFile: chooseFile,
                    onSend: send,
                    onReload: reload,
                    onFilterChanged: (value) => setState(() => filter = value),
                    onNoteKey: noteKey,
                  )
                else
                  DeviceTab(
                    busy: busy,
                    progress: progress,
                    message: message,
                    messageKey: messageKey,
                    messageIsError: messageIsError,
                    paired: paired != null,
                    hostName: hello?.host,
                    connectionLabel: connectionLabel,
                    onScanComputer: scanComputer,
                    onPastePairing: pastePairing,
                    onDisconnect: () {
                      disconnect();
                      noteKey('connectionLost');
                    },
                    onOpenLoginAssist: openLoginAssist,
                  ),
              ],
            ),
          ),
        ),
      ),
      bottomNavigationBar: DecoratedBox(
        decoration: const BoxDecoration(
            border: Border(top: BorderSide(color: CarryColors.border))),
        child: NavigationBar(
          selectedIndex: tab,
          onDestinationSelected: (value) {
            FocusManager.instance.primaryFocus?.unfocus();
            setState(() => tab = value);
          },
          destinations: [
            NavigationDestination(
                icon: const Icon(Icons.send_outlined),
                selectedIcon: const Icon(Icons.send_rounded),
                label: l10n.text('transfer')),
            NavigationDestination(
                icon: const Icon(Icons.computer_outlined),
                selectedIcon: const Icon(Icons.computer_rounded),
                label: l10n.text('devices')),
          ],
        ),
      ),
    );
  }
}
