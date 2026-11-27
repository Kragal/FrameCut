# FrameCut: edición individual de subtítulos

Primera entrega sobre Concat, rama `feat/framecut-caption-editor`. No cambia el
formato del proyecto ni reemplaza el motor. Conserva las licencias AGPL y las
atribuciones de Concat. El ejecutable sigue llamándose `concat`.

## Función implementada

En Biblioteca → Subtítulos (Captions), selecciona un clip de texto en la timeline.
La sección **Editar subtítulo seleccionado** muestra texto, inicio y fin en
segundos decimales (separador `.`). Corrige y pulsa **Aplicar cambios**.
**Restablecer** recupera los valores del documento. Cambiar de selección descarta
el borrador no aplicado. La vista previa muestra el estado aplicado; escribir en
el formulario no modifica el proyecto hasta pulsar Aplicar.

- Una operación `EditCaption`: texto y ambos extremos cambian juntos, con un
  solo deshacer/rehacer. No se llama al transcriptor.
- Rechaza texto vacío, números no finitos, inicio negativo, fin anterior/igual,
  duración menor que `MIN_LEN` y solapamientos con otros clips de la misma pista.
  Acepta extremos adyacentes. No mueve los vecinos ni crea otra pista.
- Conserva ID, pista, estilo, posición, efectos y animación del clip. Reutiliza
  el algoritmo de corrección del inspector para desplazar los rangos de estilo
  con el texto Unicode. Los estilos de texto eliminado desaparecen con él.
- Funciona con captions nuevos, SRT importado y títulos de proyectos antiguos.
  El evento lleva el ID mostrado: una selección posterior nunca redirige la
  edición a otro clip; un ID eliminado es rechazado.
- Los refrescos de progreso de transcripción no borran el borrador. Una modificación
  externa del mismo subtítulo recarga sus datos actuales.
- Interfaz en español e inglés; las otras traducciones tienen las nuevas claves
  en inglés como respaldo, sin eliminar las traducciones anteriores.

## Investigación y comparación

Consulta de documentación pública e ilustraciones, 26 de noviembre de 2026
(fecha de Lima). No se ejecutaron CapCut Desktop ni TikTok en esta máquina; las
opciones varían por versión, región y plan. No se copiaron recursos propietarios.

| Aspecto | CapCut Desktop / TikTok | Concat encontrado y decisión FrameCut |
| --- | --- | --- |
| Generación automática | CapCut permite elegir idioma/fuente y generar captions; TikTok genera texto desde voz y permite corregirlo. | `concat-speech/src/transcribe.rs`: Whisper local, detector de voz, segmentos inicio/fin/texto. Conservar CPU y modelos descargables; esta edición no requiere modelo ni red. |
| Segmentación | CapCut documenta corrección y resegmentación; los bloques se editan en la timeline. | `panes/captions.rs`: segmentos de voz o guion dividido por frases/líneas y longitud de lectura. SRT conserva tiempos. No resegmentar al corregir un bloque. |
| Edición y timeline | CapCut usa clips de caption y paneles de texto/animación. TikTok documenta corrección de texto generado, sin demostrar en las fuentes una timeline profesional equivalente. | Ya hay títulos editables en inspector y recorte/arrastre. Se añade un formulario dedicado que reúne texto e inicio/fin exactos en una transacción. |
| Estilo y posición | CapCut documenta fuente, color, tamaño, posición, plantillas y animación. La ayuda de TikTok sobre creator captions se enlaza abajo, pero no devolvió contenido legible en esta consulta. | `CaptionLook`, `Title`, `TextRun`, presets, posición y `Motion` existentes. Reutilizar y conservar. |
| Palabra y karaoke | CapCut anuncia resaltado de palabras clave. Eso no demuestra alineación acústica precisa ni edición manual de cada marca. No se confirmó por fuente primaria accesible un control de karaoke por palabra de TikTok. | Hay cajas por palabra (`concat-text`), `RevealMap` y efectos; `Segment` no transporta timestamps de palabras. Revelado visual no equivale a sincronización con la voz. Es la siguiente ampliación. |
| Vista previa/exportación | La experiencia objetivo exige que el diseño editado sobreviva al exportar. | El formulario modifica los mismos títulos que consumen `concat-host/src/titles.rs` y `concat-export`; no dibuja una segunda versión del subtítulo. SRT conserva texto/tiempos, no estilos ni animaciones (limitación del formato). |

Fuentes primarias:

- [CapCut: generación y ajuste en Desktop](https://www.capcut.com/help/how-to-recognise-subtitles).
- [CapCut: corrección y resegmentación](https://www.capcut.com/help/auto-captions-in-capcut).
- [CapCut: paneles, apariencia, plantillas y posición](https://www.capcut.com/resource/how-to-add-subtitle-in-capcut).
- [CapCut: generación y resaltado de palabras clave](https://www.capcut.com/resource/video-caption-generator).
- [TikTok: generación automática y corrección del texto](https://newsroom.tiktok.com/introducing-auto-captions?lang=en&product=marketing).
- [TikTok: accesibilidad](https://support.tiktok.com/en/using-tiktok/creating-videos/accessibility) (sin texto legible en la herramienta de consulta; no usado para afirmar controles adicionales).

## Arquitectura y siguientes entregas

La frontera de edición es `concat-doc::commands::Command::EditCaption`, independiente
 de Slint, Whisper y GPU. `concat-doc::text_edit` reúne el algoritmo de corrección
Unicode y normalización de rangos que antes vivía en el inspector/presets. Ambos
editores usan ahora esa implementación. Se conserva el documento como única
fuente del render, la timeline, el guardado y la exportación.

Próximos cambios, **no implementados todavía**:

1. Añadir metadatos opcionales de palabras al título/caption: ID estable, rango
   Unicode, inicio y fin en ticks relativos al clip, origen y estado de alineación.
   Ausencia de metadatos significa caption antiguo válido. Incorporar lectura,
   escritura y round trips antes de activarlo en interfaz.
2. Obtener alineación local de palabras desde Whisper/token alignment. No inventar
   tiempos acústicos repartiendo uniformemente la duración entre palabras.
   Permitir ajustes manuales sin reejecutar toda la transcripción.
3. Usar el mismo mapeo de correcciones para conservar palabras no afectadas;
   marcar las palabras cambiadas como pendientes de alineación. Cambiar solo
   tiempos de la frase debe tener una política explícita de desplazamiento/escala.
4. Evaluar estado activo/karaoke con intervalos `[inicio, fin)` y la misma función
   temporal para preview y exportación, reutilizando layout y `RevealMap`.
   Comprobar bordes, Unicode, bidireccionalidad y CPU con pruebas de frames.
5. Plantillas originales como datos versionados sobre `Title`, `TextRun`,
   `CaptionLook` y `Motion`; estilos estáticos primero, efectos por palabra después.
   SRT seguirá siendo una salida de texto/tiempos; el vídeo conservará la apariencia.

No se introduce una suscripción, servicio remoto obligatorio ni GPU dedicada
para editar subtítulos. Las limitaciones de hardware del editor base permanecen.

## Comprobación en Windows

Requisitos del proyecto: Rust 1.93.1 (rustup lee `src/rust-toolchain.toml`), Visual
Studio Build Tools con C++, Windows SDK, CMake, LLVM/libclang y FFmpeg **7+ shared
con cabeceras y bibliotecas de desarrollo**. Un `ffmpeg.exe` aislado no basta.
Consulta `.github/workflows/build-app.yml` para la preparación completa, incluidas
las DLL de ONNX y empaquetado. No se generó un instalador Windows en Linux.

Tras disponer de esta rama local o publicada, abre Developer PowerShell x64:

```powershell
git switch feat/framecut-caption-editor
$env:FFMPEG_DIR = 'C:\deps\ffmpeg'
$env:LIBCLANG_PATH = 'C:\Program Files\LLVM\bin'
$env:Path = "$env:FFMPEG_DIR\bin;$env:LIBCLANG_PATH;$env:Path"
cd src
cargo test -p concat-doc
cargo test -p concat corrected_caption_exports_without_regeneration
cargo run -p concat --profile quick
```

1. Importa `docs/framecut/editable-captions.srt` desde Captions → Import SRT.
   No hace falta descargar un modelo de transcripción ni importar audio.
2. Selecciona el primer clip. Abre **Editar subtítulo seleccionado**. Pon
   `Texto corregido`, inicio `1.250` y fin `4.500`; aplica.
3. Reproduce o mueve el cabezal a 2 s. Comprueba texto, posición y estilo.
   La segunda frase debe seguir en 5–7 s. Prueba Ctrl+Z y Ctrl+Y.
4. Intenta fin `6`, inicio `-1`, `NaN` o texto vacío: la operación debe rechazarse
   sin cambiar ninguno de los clips. Restablece el borrador para continuar.
5. Guarda, cierra y abre el proyecto. Exporta SRT: el primer intervalo debe ser
   `00:00:01,250 --> 00:00:04,500`; el segundo no debe cambiar.
6. Exporta vídeo y compara los mismos frames de 2 s y 4.5 s con la vista previa,
   con igual resolución, fuente y calidad. Comprueba también una frase con estilo
   por palabra y otra con animación. Esta comprobación visual en Windows está
   pendiente; compartir renderizador evita duplicación, pero no sustituye la prueba.

Los resultados de los comandos ejecutados en esta entrega se registran en
`validation.md`.
