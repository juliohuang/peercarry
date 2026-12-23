import 'package:flutter/material.dart';
import 'package:flutter_localizations/flutter_localizations.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'app_localizations.dart';
import 'app_theme.dart';
import 'connection_client.dart';
import 'home_page.dart';

export 'home_page.dart' show HomePage;

void main() => runApp(const PeerCarryApp());

abstract interface class LanguagePreferenceStore {
  Future<String?> load();
  Future<bool> save(String languageName);
}

class SharedPreferencesLanguagePreferenceStore
    implements LanguagePreferenceStore {
  const SharedPreferencesLanguagePreferenceStore();

  static const _key = 'mobile.language';

  @override
  Future<String?> load() async =>
      (await SharedPreferences.getInstance()).getString(_key);

  @override
  Future<bool> save(String languageName) async =>
      (await SharedPreferences.getInstance()).setString(_key, languageName);
}

class PeerCarryApp extends StatefulWidget {
  const PeerCarryApp({
    super.key,
    this.pair = PairedConnection.pair,
    this.preferenceStore = const SharedPreferencesLanguagePreferenceStore(),
  });

  final Future<PairedConnection> Function(ConnectionTicket) pair;
  final LanguagePreferenceStore preferenceStore;

  static Future<void>? openLanguagePicker(BuildContext context) => context
      .findAncestorStateOfType<_PeerCarryAppState>()
      ?.openLanguagePicker(context);

  @override
  State<PeerCarryApp> createState() => _PeerCarryAppState();
}

class _PeerCarryAppState extends State<PeerCarryApp> {
  AppLanguage _language = AppLanguage.system;
  bool _languageTouched = false;

  @override
  void initState() {
    super.initState();
    _restoreLanguage();
  }

  Future<void> _restoreLanguage() async {
    try {
      final saved = await widget.preferenceStore.load();
      final selected = AppLanguage.values.where((value) => value.name == saved);
      if (!mounted || selected.isEmpty || _languageTouched) return;
      setState(() => _language = selected.first);
    } catch (_) {
      // Keep the system-language default if local storage cannot be read.
    }
  }

  Future<bool> _selectLanguage(AppLanguage language) async {
    setState(() {
      _languageTouched = true;
      _language = language;
    });
    try {
      return await widget.preferenceStore.save(language.name);
    } catch (_) {
      return false;
    }
  }

  @override
  Widget build(BuildContext context) => MaterialApp(
        title: 'PeerCarry',
        debugShowCheckedModeBanner: false,
        theme: carryTheme(),
        locale: switch (_language) {
          AppLanguage.system => null,
          AppLanguage.simplifiedChinese => const Locale('zh', 'CN'),
          AppLanguage.english => const Locale('en'),
        },
        supportedLocales: AppLocalizations.supportedLocales,
        localizationsDelegates: const [
          AppLocalizations.delegate,
          GlobalMaterialLocalizations.delegate,
          GlobalWidgetsLocalizations.delegate,
          GlobalCupertinoLocalizations.delegate,
        ],
        localeResolutionCallback: (locale, supportedLocales) =>
            AppLocalizations.resolve(locale),
        home: HomePage(pair: widget.pair),
      );

  Future<void> openLanguagePicker(BuildContext context) async {
    final selected = await showModalBottomSheet<AppLanguage>(
      context: context,
      builder: (context) {
        final l10n = AppLocalizations.of(context);
        return SafeArea(
          child: Column(mainAxisSize: MainAxisSize.min, children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(20, 20, 20, 8),
              child: Align(
                alignment: Alignment.centerLeft,
                child: Text(l10n.text('languageTitle'),
                    style: const TextStyle(
                        fontSize: 18, fontWeight: FontWeight.w700)),
              ),
            ),
            for (final language in AppLanguage.values)
              Semantics(
                  checked: language == _language,
                  inMutuallyExclusiveGroup: true,
                  child: ListTile(
                    leading: Icon(
                        language == _language
                            ? Icons.radio_button_checked
                            : Icons.radio_button_unchecked,
                        color: Theme.of(context).colorScheme.primary),
                    title: Text(switch (language) {
                      AppLanguage.system => l10n.text('system'),
                      AppLanguage.simplifiedChinese => l10n.text('chinese'),
                      AppLanguage.english => l10n.text('english'),
                    }),
                    onTap: () => Navigator.pop(context, language),
                  )),
            const SizedBox(height: 12),
          ]),
        );
      },
    );
    if (selected != null &&
        !await _selectLanguage(selected) &&
        context.mounted) {
      final effectiveLocale = switch (_language) {
        AppLanguage.system => AppLocalizations.resolve(
            WidgetsBinding.instance.platformDispatcher.locale),
        AppLanguage.simplifiedChinese => const Locale('zh', 'CN'),
        AppLanguage.english => const Locale('en'),
      };
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text(
              AppLocalizations(effectiveLocale).text('languageSaveFailed')),
        ),
      );
    }
  }
}
