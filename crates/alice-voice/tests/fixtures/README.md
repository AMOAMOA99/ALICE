# Тестовая запись для критерия Шага 12.4

`ru_command_16k.wav` — фраза **«Алиса, открой браузер»**, синтезированная
локально голосом Windows `Microsoft Irina Desktop` (ru-RU) через
`System.Speech.Synthesis` и приведённая к 16 кГц/моно/16 бит линейной
интерполяцией. Сторонних записей и прав третьих лиц нет.

Файл нужен, чтобы критерий распознавания проверялся на настоящем звуке
детерминированно, без зависимости от микрофона и произношения оператора.
Живой микрофон проверяется отдельным сценарием.

Пересоздать запись:

```powershell
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
$s.SelectVoice("Microsoft Irina Desktop")
$s.SetOutputToWaveFile("$env:TEMP\alice-voice-raw.wav")
$s.Speak("Алиса, открой браузер")
$s.Dispose()
# затем привести к 16 кГц/моно/16 бит любым ресемплером
```
