Feature: The app under test
  `bdd_main!(|harness| ...)` serves the app in process, and relative URLs
  resolve against it.

  Scenario: Opening a page by its path
    Given I navigate to "/greeting"
    Then "h1" should have text "Hello from the app"
