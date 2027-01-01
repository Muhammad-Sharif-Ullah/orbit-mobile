# API calls in Orbit's Network tab

Orbit cannot look into the encrypted traffic of an app, and does not try to. Without help it shows
how many bytes the app moved and which servers it was connected to. The app can tell the rest: one
line in its normal log for each call.

```text
ORBIT_NET {"method":"POST","url":"https://api.example.com/login","status":401,"ms":182}
```

Orbit reads the line on an Android device and on an iOS simulator, in every run that is recorded
(`--save-log`, or any run in the app). The call then stands in Analytics → Network and in the lane
"API calls" of the timeline. On a real iPhone or iPad Orbit reads no app log.

| Field | | |
| --- | --- | --- |
| `method`, `url` | required | |
| `status` | optional | the HTTP status; 400 and above counts as failed |
| `ms` | optional | how long the call took |
| `sent`, `received` | optional | bytes |
| `error` | optional | why there was no answer; the call counts as failed |

Write the line when the call is over, on one line, and keep it under 900 characters: the
system cuts long lines, and a call that was cut is shown as "not readable". Of a cut line, parts can
stay in `app.log` when other lines came in between.

Of one test the first 5000 calls are kept; Analytics says when there were more.

## What is saved

- From these lines: only the fields above. The part of the address after `?`, a user name in it,
  and every other field are dropped before anything is written, also in `app.log`.
- **All other lines of the app's log are saved as they are.** Only the values given to Orbit as
  secrets (`-e`, `.env`) are hidden in them. What an app prints about its users is then in the saved
  run: look at the Logs tab before you pass one on.

## Flutter with Dio

```dart
import 'dart:convert';
import 'package:dio/dio.dart';

/// Writes one line for each API call, for Orbit's Network tab.
class OrbitLog extends Interceptor {
  static const _start = 'orbit_start';

  @override
  void onRequest(RequestOptions options, RequestInterceptorHandler handler) {
    options.extra[_start] = DateTime.now();
    handler.next(options);
  }

  @override
  void onResponse(Response response, ResponseInterceptorHandler handler) {
    _tell(response.requestOptions, response, null);
    handler.next(response);
  }

  @override
  void onError(DioException err, ErrorInterceptorHandler handler) {
    // With an answer the status says what went wrong.
    _tell(err.requestOptions, err.response,
        err.response == null ? err.type.name : null);
    handler.next(err);
  }

  void _tell(RequestOptions request, Response? response, String? error) {
    final start = request.extra[_start] as DateTime?;
    final bytes = int.tryParse(response?.headers.value('content-length') ?? '');
    // `print`, not `log` of dart:developer: that one does not reach the device's log.
    print('ORBIT_NET ${jsonEncode({
          'method': request.method,
          'url': request.uri.toString().split('?').first,
          if (response?.statusCode != null) 'status': response!.statusCode,
          if (start != null)
            'ms': DateTime.now().difference(start).inMilliseconds,
          if (bytes != null) 'received': bytes,
          if (error != null) 'error': error,
        })}');
  }
}
```

```dart
dio.interceptors.add(OrbitLog());
```

To have the lines in test builds only, put a switch around it:

```dart
if (const bool.fromEnvironment('ORBIT')) dio.interceptors.add(OrbitLog());
// flutter build apk --dart-define=ORBIT=true
```

## Other apps

- **Kotlin or Java:** `Log.i("Net", "ORBIT_NET " + json)`, for example in an OkHttp `Interceptor`.
- **Swift:** `NSLog("%@", "ORBIT_NET " + json)`, or a `Logger` with `privacy: .public` at the level
  `info` or higher. Swift's `print` and `Logger.debug` do not go to the log Orbit reads.

## What the servers do not tell

The list of servers is read about once a second. A connection that lasted less than that can be
missed, and an address belongs to a server, not to a call. Orbit looks up no names.
