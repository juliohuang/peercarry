import 'dart:async';
import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'app_localizations.dart';
import 'app_theme.dart';
import 'login_assist_client.dart';
import 'login_assist_scanner.dart';
import 'login_assist_widgets.dart';

class LoginAssistPage extends StatefulWidget {
  const LoginAssistPage({super.key});
  @override
  State<LoginAssistPage> createState() => _LoginAssistPageState();
}

class _LoginAssistPageState extends State<LoginAssistPage>
    with WidgetsBindingObserver {
  static const privacy = MethodChannel('dev.peercarry/privacy');
  final ticket = TextEditingController();
  final input = TextEditingController();
  LoginAssistClient? client;
  Map<String, dynamic>? state;
  Map<String, dynamic>? frame;
  Uint8List? pixels;
  String? field;
  String message = '';
  String? messageKey;
  bool busy = false;
  bool clicks = false;
  int generation = 0;
  Timer? timer;
  String get phase => state?['status']?['phase'] as String? ?? '';
  int get epoch => state?['status']?['epoch'] as int? ?? 0;
  AppLocalizations get l10n => AppLocalizations.of(context);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    unawaited(privacy.invokeMethod<void>('enable').catchError((_) {}));
    timer = Timer.periodic(const Duration(seconds: 2), (_) {
      if (client != null && !busy) unawaited(run((c) => c.command('state')));
    });
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState lifecycle) {
    if (lifecycle != AppLifecycleState.resumed) stop();
  }

  void clearPrivate() {
    input.clear();
    if (pixels != null) unawaited(MemoryImage(pixels!).evict());
    pixels?.fillRange(0, pixels!.length, 0);
    pixels = null;
    frame = null;
    clicks = false;
  }

  void stop() {
    generation++;
    final old = client;
    client = null;
    clearPrivate();
    ticket.clear();
    state = null;
    field = null;
    busy = false;
    if (old != null) unawaited(old.disconnect());
    if (mounted) {
      setState(() {
        message = '';
        messageKey = 'connectionEnded';
      });
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    timer?.cancel();
    generation++;
    final old = client;
    if (old != null) unawaited(old.disconnect());
    clearPrivate();
    ticket.dispose();
    input.dispose();
    unawaited(privacy.invokeMethod<void>('disable').catchError((_) {}));
    super.dispose();
  }

  void apply(Map<String, dynamic> data) {
    final oldEpoch = epoch;
    state = data;
    final fields = (data['fields'] as List).cast<Map<String, dynamic>>();
    if (!fields.any((f) => f['id'] == field)) {
      field = fields.isEmpty ? null : fields.first['id'] as String;
    }
    if (oldEpoch != epoch || phase != 'Controlling') clearPrivate();
    if (data['data']?['png'] is String) {
      if (pixels != null) unawaited(MemoryImage(pixels!).evict());
      pixels?.fillRange(0, pixels!.length, 0);
      pixels = base64Decode(data['data']['png'] as String);
      frame = data['data'] as Map<String, dynamic>;
    }
  }

  Future<void> scanAndConnect() async {
    final value = await Navigator.of(context).push<String>(
        MaterialPageRoute(builder: (_) => const LoginAssistScanner()));
    if (value != null && mounted) {
      ticket.text = value;
      await connect();
    }
  }

  Future<void> connect() async {
    if (busy) return;
    final current = ++generation;
    setState(() {
      busy = true;
      message = '';
      messageKey = null;
    });
    LoginAssistClient? candidate;
    try {
      final parsed = LoginTicket.parse(ticket.text);
      ticket.clear();
      candidate = LoginAssistClient(parsed);
      await candidate.pair(parsed);
      final result = await candidate.command('state');
      if (!mounted || current != generation) {
        candidate.close();
        return;
      }
      client = candidate;
      apply(result);
    } catch (e) {
      candidate?.close();
      if (mounted && current == generation) {
        message = '';
        messageKey = 'loginPairFailed';
      }
    } finally {
      if (mounted && current == generation) setState(() => busy = false);
    }
  }

  Future<void> run(
      Future<Map<String, dynamic>> Function(LoginAssistClient) action) async {
    final c = client;
    if (c == null || busy) return;
    final current = generation;
    setState(() => busy = true);
    try {
      final result = await action(c);
      if (!mounted || current != generation) return;
      setState(() {
        apply(result);
        message = '';
        messageKey = null;
      });
    } catch (e) {
      if (!mounted || current != generation) return;
      clearPrivate();
      final code = e is LoginAssistException ? e.code : '';
      if (['UNAUTHORIZED', 'CONNECTION_FAILED', 'DISCONNECTED']
          .contains(code)) {
        stop();
      }
      message = '';
      messageKey =
          ['UNAUTHORIZED', 'CONNECTION_FAILED', 'DISCONNECTED'].contains(code)
              ? 'loginSessionFailed'
              : 'loginActionFailed';
    } finally {
      if (mounted && current == generation) setState(() => busy = false);
    }
  }

  Future<void> send() async {
    if (field == null || input.text.isEmpty || busy) return;
    final value = input.text;
    input.clear();
    await run((c) => c.fill(epoch, field!, value));
  }

  Future<void> expandViewport() async {
    final confirmed = await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
                title: Text(l10n.text('refreshPageQuestion')),
                content: Text(l10n.text('fullPageNotice')),
                actions: [
                  TextButton(
                      onPressed: () => Navigator.pop(context, false),
                      child: Text(l10n.text('cancel'))),
                  FilledButton(
                      onPressed: () => Navigator.pop(context, true),
                      child: Text(l10n.text('allowView')))
                ]));
    if (confirmed == true && mounted) {
      await run((c) => c.command('expand', {'epoch': epoch}));
    }
  }

  Future<void> handBack() async {
    final confirmed = await showDialog<bool>(
        context: context,
        builder: (context) => AlertDialog(
                title: Text(l10n.text('loginConfirmTitle')),
                content: Text(l10n.text('loginRevokeNotice')),
                actions: [
                  TextButton(
                      onPressed: () => Navigator.pop(context, false),
                      child: Text(l10n.text('continueAction'))),
                  FilledButton(
                      onPressed: () => Navigator.pop(context, true),
                      child: Text(l10n.text('returnComputer')))
                ]));
    if (confirmed == true && mounted) {
      await run((c) => c.command('hand_back', {'epoch': epoch}));
    }
  }

  String phaseLabel() => switch (phase) {
        'AwaitingUser' => l10n.text('awaitingTarget'),
        'Controlling' => l10n.text('phoneControl'),
        'Suspended' => l10n.text('targetChanged'),
        'Expired' => l10n.text('authorizationExpired'),
        'Completed' => l10n.text('returnedToComputer'),
        'Cancelled' => l10n.text('cancelled'),
        'ResumeFailed' => l10n.text('executorResumeFailed'),
        _ => l10n.text('connectionStateNone'),
      };

  @override
  Widget build(BuildContext context) {
    final fields =
        (state?['fields'] as List? ?? []).cast<Map<String, dynamic>>();
    return Scaffold(
      backgroundColor: CarryColors.background,
      appBar: AppBar(title: Text(l10n.text('loginPageTitle')), actions: [
        IconButton(
            onPressed: client == null ? null : stop,
            icon: const Icon(Icons.link_off),
            tooltip: l10n.text('disconnectRevoke')),
      ]),
      body: SafeArea(
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 640),
            child: ListView(
              padding: const EdgeInsets.fromLTRB(20, 12, 20, 32),
              children: [
                if (client == null)
                  LoginAssistPairingView(
                    ticketController: ticket,
                    busy: busy,
                    onScan: scanAndConnect,
                    onConnect: connect,
                  )
                else ...[
                  LoginAssistStatusCard(
                    origin: state?['target']?['origin'] as String? ?? '',
                    phase: phase,
                    phaseLabel: phaseLabel(),
                    busy: busy,
                    onApprove: () =>
                        run((c) => c.command('approve', {'epoch': epoch})),
                    onReloadTarget: () => run((c) => c.command('refresh')),
                    onHandBack: handBack,
                  ),
                  if (phase == 'Controlling') ...[
                    const SizedBox(height: 16),
                    LoginAssistViewportCard(
                      busy: busy,
                      clicks: clicks,
                      pixels: pixels,
                      frame: frame,
                      onRefreshFrame: () =>
                          run((c) => c.command('frame', {'epoch': epoch})),
                      onExpandViewport: expandViewport,
                      onToggleClicks: (value) => setState(() => clicks = value),
                      onTapPoint: (x, y, revision) =>
                          unawaited(run((c) => c.click(epoch, x, y, revision))),
                    ),
                    const SizedBox(height: 16),
                    LoginAssistFillCard(
                      fields: fields,
                      selectedField: field,
                      inputController: input,
                      busy: busy,
                      onFieldChanged: (value) => setState(() {
                        input.clear();
                        field = value;
                      }),
                      onSend: send,
                    ),
                    const SizedBox(height: 16),
                    LoginAssistHandBackCard(
                      busy: busy,
                      onHandBack: handBack,
                    ),
                  ],
                ],
                if (busy) const LinearProgressIndicator(),
                if (message.isNotEmpty || messageKey != null)
                  Padding(
                      padding: const EdgeInsets.only(top: 12),
                      child: CarryNotice(
                          text: messageKey == null
                              ? message
                              : l10n.text(messageKey!),
                          isError: messageKey != 'connectionEnded')),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
