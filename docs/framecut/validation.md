# Validación de la primera edición de subtítulos

Entorno: Linux x86_64; Rust **1.93.1**, versión fijada por el repositorio.
Base: `0fab8e2f`; rama `feat/framecut-caption-editor`. Sin cambios en `main`.

| Comprobación | Resultado |
| --- | --- |
| `cargo test -p concat-doc` | **307 pruebas pasaron**, 0 fallos; incluye unitarias, integración, propiedades y doctests. |
| `cargo clippy -p concat-doc --all-targets -- -D warnings` | **Pasó**. |
| `cargo fmt --all -- --check` | **Pasó**. |
| `python3 scripts/locales.py --check` | **Pasó**: ninguna clave faltante/obsoleta. Avisa de textos aún en inglés, incluidos los nuevos respaldos. |
| `git diff --check` | **Pasó**. |
| Compilación aislada de `ui/app.slint` con `slint-build 1.18.1` | **Pasó**: generó el árbol completo de Rust. Advertencias preexistentes de `viewport-height` en `modal.slint` y `TextLink` sin uso en `start.slint`. No equivale a compilar/enlazar ni ejecutar la aplicación. |
| `cargo check -p concat` | **Bloqueado** en `yeslogic-fontconfig-sys`: no existe `fontconfig.pc`. |
| `cargo test --workspace` | **Intentado e interrumpido** durante la recompilación de dependencias, tras confirmar las dependencias nativas faltantes en el check. No se declara aprobado. |
| Prueba nueva `corrected_caption_exports_without_regeneration` del crate `concat` | **Añadida, pendiente de ejecución** con las dependencias nativas del editor instaladas. |
| Ejecutable/instalador Windows y comparación visual preview/vídeo | **No ejecutados** en este entorno Linux. |

Las nuevas pruebas del núcleo verifican la edición atómica, deshacer/rehacer,
texto Unicode, estilos por palabra, inmutabilidad de vecinos, tiempos negativos,
invertidos, vacíos o demasiado cortos, colisiones, adyacencia exacta, operación
sin cambios, ID eliminado, títulos antiguos y guardado/reapertura del proyecto.
La prueba original del algoritmo de corrección del inspector se trasladó al
núcleo y también se ejecutó allí.

La comprobación Slint se hizo en un paquete temporal fuera del repositorio con
`slint-build = "=1.18.1"`, llamando a `compile_with_config` sobre
`src/crates/concat/ui/app.slint` y `EmbedResourcesKind::EmbedFiles`, en un hilo con
512 MiB de pila como el build script original. Comprobó sintaxis, tipos y enlaces
del árbol Slint; no sustituyó la comprobación de los callbacks Rust de la app.

Además de fontconfig, `pkg-config` no encontró `libavutil`, `libavcodec` ni `alsa`;
no se encontraron `clang` ni `cmake` en PATH. La compilación y las pruebas completas
requieren preparar las dependencias nativas documentadas en `src/README.md` y
`.github/workflows/build-app.yml`. No se modificaron ni rebajaron esas dependencias.

Para repetir la comprobación funcional en Windows, usar `subtitles.md` y el SRT
incluido. La garantía visual sigue pendiente de esa comprobación: esta entrega
conserva el renderizador compartido y no introduce un render alternativo.
