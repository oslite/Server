(function () {
  var params = new URLSearchParams(window.location.hash.slice(1));
  var secret = params.get("secret");
  var key = params.get("key");
  var parent = params.get("parent");
  var allowedParents = [window.location.origin, "tauri://localhost", "http://tauri.localhost", "https://tauri.localhost"];
  window.history.replaceState(null, "", window.location.pathname);

  var framed = window.parent !== window && allowedParents.indexOf(parent) !== -1;

  function notify(event, message) {
    if (framed) window.parent.postMessage({ source: "solis-checkout", event: event, message: message || null }, parent);
  }

  function fail(message) {
    var element = document.getElementById("message");
    element.textContent = message;
    element.hidden = false;
    notify("error", message);
  }

  if (!framed || !secret || !key || typeof window.Stripe !== "function") {
    fail("This checkout link isn't valid. Close it and start checkout again from Solis.");
    return;
  }

  var stripe = window.Stripe(key);
  var create = stripe.createEmbeddedCheckoutPage || stripe.initEmbeddedCheckout;
  create
    .call(stripe, {
      fetchClientSecret: function () {
        return Promise.resolve(secret);
      },
      onComplete: function () {
        notify("complete");
      },
    })
    .then(function (checkout) {
      checkout.mount("#checkout");
      notify("ready");
    })
    .catch(function () {
      fail("Checkout couldn't load. Close it and try again.");
    });
})();
