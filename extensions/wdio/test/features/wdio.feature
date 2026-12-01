Feature: WebdriverIO commands on ferridriver

  Background:
    Given I open the fixture

  Scenario: elements, state and text
    Then "#out" is not displayed but exists
    And "#hidden" is not displayed
    And "#faded" is not displayed
    And "#go" is clickable and "#disabled" is not enabled
    And "#mixed" has text "Save now"
    And "#far" is displayed but not in the viewport
    When I click "#go"
    Then "#out" has text "clicked"
    And clicks follow WebDriver Element Click

  Scenario: link text and element-with-text selectors
    Then the link "=Other page" exists
    And the link "*=Other" exists
    And the element "p*=Save" exists
    And the element "h1=Fixture" exists

  Scenario: values, selects, checkboxes and files
    When I set "#name" to "Salama"
    Then "#name" has value "Salama"
    When I add "!" to "#name"
    Then "#name" has value "Salama!"
    When I set "#name" to "*aB3!5Q$4#%^&()_+-=[]{};:',.<>/?`~| zZ9"
    Then "#name" has value "*aB3!5Q$4#%^&()_+-=[]{};:',.<>/?`~| zZ9"
    When I select "Beta" by visible text in "#pick"
    Then "#pick" has value "b"
    When I select attribute "data-code" "bee" in "#pick"
    Then "#pick" has value "b"
    When I click "#check"
    Then "#check" is selected
    When I upload "fixtures/frame.html" into "#file"
    Then "#file" holds a file named "frame.html"

  Scenario: element arrays
    Then "#list li" has 3 elements
    And function selectors find what the function returns
    And the texts of "#list li" are "one,two,three"
    And the second "#list li" says "two"
    And indexing "#list li" before awaiting it reads "two", counts 3 and finds nothing past the end
    And "#list" has 3 children
    And a selector chained from "#slot-a" may name "#slot-a" itself

  Scenario: offsets, CSS and geometry
    When I click "#pad" at 30, 10 from its center
    Then "#pad" was pressed at 130,60
    When I move to "#pad" at 5, 7 and press
    Then "#pad" was pressed at 5,7
    And "#pad" has background "#0a141e"
    And "#pad" is 200 by 100

  Scenario: keys and actions
    When I click "#name"
    And I press Control and a
    Then the keys log reads "mod+a;"
    When I clear "#name" the way a suite on this platform does
    Then "#name" has value ""

  Scenario: execute and executeAsync spread their arguments
    Then execute returns the tag names of "#go" and "#name"
    And executeAsync doubles 21
    And a regex step leaves its unmatched optional group null
    And a regex step passes its matched optional group as text

  Scenario: frames and windows
    When I switch to the frame "#frame"
    Then "#inside" has text "inside the frame"
    When I switch to the frame "#nested"
    Then "#deep" has text "deep inside"
    When I switch to the top frame
    Then "#go" is displayed
    When I open "/other.html" in a new window
    Then the title is "Other"
    And there are 2 windows
    When I switch back to the first window
    Then the title is "WDIO shim fixture"

  Scenario: testing-library queries
    Then findByRole button "Go now" is found
    And getByText "Save" finds "#mixed"
    And queryByText "Missing" is null
    And findByLabelText "Your name" has value "initial"
    And getByPlaceholderText "Type a name" exists
    And getByTestId "heading" has text "Fixture"
    And findByRole$ button "Go now" clicks through
    And within "#list" getAllByRole listitem finds 3

  Scenario: expect-webdriverio matchers
    Then expect matchers pass on the fixture
    And expect awaits chainable and pending subjects
    And WebDriver attribute and Jest-matcher semantics hold
    And a failing matcher reports the selector
