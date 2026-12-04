# Roteiro de audição — ytmusic-rs 2.0

As amostras são geradas pelo **código real** do app (o `Consumer` da saída de
áudio, o ganho do ReplayGain e a mixagem 5.1 do decodificador), não por uma
simulação à parte. Nada aqui foi aprovado por ouvido ainda: os testes automáticos
medem degraus, envelope, tom, duração e energia, mas a aprovação auditiva é sua.

## Gerar

```powershell
cargo test --release live_v20_listening_samples -- --ignored --nocapture
```

As amostras vão para `target\v20-audicao` (ou para a pasta em `YTMUSIC_LISTEN_DIR`).
Para ouvir o tom preservado com **uma música sua**, aponte um arquivo que o app toque
(MP3, FLAC, M4A, Opus, WAV…):

```powershell
$env:YTMUSIC_LISTEN_INPUT = "C:\Música\alguma-faixa.flac"; cargo test --release live_v20_listening_samples -- --ignored --nocapture
```

Ouça cada par em **fone** e depois em **alto-falante**, com volume confortável (os
estalos aparecem mais no fone; graves e ecos, no alto-falante).

## O que ouvir

| Arquivo | O que deve acontecer | Defeito a procurar |
|---|---|---|
| `01-seek-antes-corte-seco.wav` × `01-seek-2.0-fade.wav` | No 2 s a música muda de trecho. Na 2.0 a troca é limpa. | "Tic"/estalo no instante do corte (esperado só no "antes"). |
| `02-troca-manual-2.0-fade.wav` | Troca de faixa sem estalo. | Estalo ou buraco audível. |
| `03-stop-antes-corte-seco.wav` × `03-stop-2.0-fade.wav` | Parada no 2 s; na 2.0 some em ~8 ms. | Estalo no fim (esperado só no "antes"). |
| `04-modo-falar-20pct.wav` | 2 s normal, 3 s bem mais baixo (20%), volta em ~¼ s. | Degrau seco ao abaixar/voltar; "bombeamento". |
| `05-timer-fade-8s.wav` | Em 1,5 s começa um fade suave de 8 s até o silêncio. | Fim abrupto, degraus no volume. |
| `06-velocidade-*-tom-preservado.wav` × `-tradicional.wav` (0,5× a 2×) | Preservado: a voz e o acorde ficam no **mesmo tom** em qualquer velocidade. Tradicional: o tom sobe/desce junto. | Eco/"flanger" na voz; ataques do bumbo/caixa duplicados (esperado um pouco a 0,5×); graves trêmulos; distorção. |
| `07-replaygain-sem-tag.wav` × `07-replaygain-com-tag.wav` | Com a tag, o mesmo trecho soa mais baixo (normalizado para −14 LUFS), sem distorção. | Distorção/limitador "apertando" na versão sem tag não é defeito do ReplayGain; na com tag, não deve haver. |
| `08-5.1-antes-so-frente.wav` × `08-5.1-2.0-mixado.wav` | Antes: a voz (canal central) some. 2.0: a voz aparece no meio, a música nos lados. | Voz fraca demais, graves sumindo, estéreo "embolado". |
| `09-sua-musica-*` (opcional) | Sua música a 1,5× e 0,75× nos dois modos. | Os mesmos do item 6, agora com música real. |

## Anote

Para cada item: **fone ok / alto-falante ok / defeito (o quê e em que segundo)**. Um
defeito no item 6 com música real (não com voz) é a limitação conhecida do WSOLA
(leve eco nos ataques); defeito com voz ou nos itens 1–5 é bug.
